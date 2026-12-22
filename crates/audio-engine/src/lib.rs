// Adapted from AudioNet (MIT), crates/audionet-engine/src/{receiver,playout,adaptive}.rs. See third_party/audionet/LICENSE.
//! OS-free packet playout. Run `Engine` on a dedicated worker, then use `ring`
//! to hand samples to a realtime callback. Engine methods may allocate.
mod clock;
pub mod controller;
mod live;
pub mod resample;
pub mod ring;
#[cfg(test)]
mod tests;
use audio_transport::{frames_per_packet, Packet};
use audio_types::Format;
use clock::SourceClock;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Listen,
    Watch,
    Live,
}
impl Profile {
    pub fn ceiling_ms(self) -> f64 {
        match self {
            Self::Listen => 500.0,
            Self::Watch => 100.0,
            Self::Live => 25.0,
        }
    }
    pub fn start_ms(self) -> f64 {
        match self {
            Self::Listen => 700.0,
            Self::Watch => 16.0,
            Self::Live => 12.0,
        }
    }
    pub fn nack(self) -> bool {
        self != Self::Live
    }
}
impl std::str::FromStr for Profile {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "listen" => Ok(Self::Listen),
            "watch" => Ok(Self::Watch),
            "live" => Ok(Self::Live),
            _ => Err("profile must be listen, watch or live".into()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DriftMode {
    Hybrid,
    ContinuousResampling,
    Disabled,
}
/// All drift limits live here, in milliseconds except the amplitude threshold.
#[derive(Clone, Copy, Debug)]
pub struct DriftConfig {
    pub listen_soft_ms: f64,
    pub listen_hard_ms: f64,
    pub watch_soft_ms: f64,
    pub watch_hard_ms: f64,
    pub digital_threshold_ms: f64,
    pub quiet_peak: f32,
    pub correction_ms: f64,
    pub crossfade_ms: f64,
}
impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            listen_soft_ms: 20.0,
            listen_hard_ms: 200.0,
            watch_soft_ms: 5.0,
            watch_hard_ms: 15.0,
            digital_threshold_ms: 1.0,
            quiet_peak: 0.001,
            correction_ms: 10.0,
            crossfade_ms: 1.0,
        }
    }
}
impl DriftConfig {
    pub fn limits(self, p: Profile) -> (f64, f64) {
        match p {
            Profile::Listen => (self.listen_soft_ms, self.listen_hard_ms),
            _ => (self.watch_soft_ms, self.watch_hard_ms),
        }
    }
}
#[derive(Clone, Debug)]
pub struct Config {
    /// Raw same-machine input: device buffering only, without network recovery.
    pub local: bool,
    pub format: Format,
    pub stream_id: u64,
    pub profile: Profile,
    pub drift_mode: DriftMode,
    pub drift: DriftConfig,
    pub margin_ms: f64,
    pub initial_target_ms: Option<f64>,
    /// On a low-jitter Live path, drain sustained excess above the target
    /// faster without dropping samples or relaxing the resampling limit.
    pub live_catchup: bool,
    /// Network Live only. Never play an unavailable prefix as an equally long
    /// period of silence when joining after the source has started.
    pub live_join: bool,
    /// Allow bounded gap recovery for network Live. Not a new latency
    /// ceiling: every added frame still counts against the profile.
    pub live_protection: bool,
    pub stable_seconds: f64,
    pub shrink_step_ms: f64,
    pub capacity_ms: f64,
    pub nack_interval_ms: f64,
}
impl Config {
    pub fn new(profile: Profile, stream_id: u64, format: Format) -> Self {
        Self {
            local: false,
            format,
            stream_id,
            profile,
            drift_mode: if profile == Profile::Live {
                DriftMode::ContinuousResampling
            } else {
                DriftMode::Hybrid
            },
            drift: DriftConfig::default(),
            margin_ms: if profile == Profile::Live { 8.0 } else { 12.0 },
            initial_target_ms: None,
            live_catchup: false,
            live_join: false,
            live_protection: false,
            stable_seconds: 30.0,
            shrink_step_ms: 1.0,
            capacity_ms: 2000.0,
            nack_interval_ms: 12.0,
        }
    }
    pub fn local(profile: Profile, stream_id: u64, format: Format) -> Self {
        Self {
            local: true,
            initial_target_ms: Some(4.),
            margin_ms: 2.,
            drift: DriftConfig {
                correction_ms: 3.,
                crossfade_ms: 1.,
                ..DriftConfig::default()
            },
            ..Self::new(profile, stream_id, format)
        }
    }
}
/// One contiguous concealed source run. Updated if a packet later arrives.
/// Times use the caller's monotonic clock; `output_frame` is the output timeline.
#[derive(Clone, Debug, Serialize)]
pub struct ConcealmentIncident {
    pub id: u64,
    pub stream_id: u64,
    pub output_time_ns: u64,
    pub output_frame: u64,
    pub source_frame: u64,
    pub frames: u64,
    pub nack_attempts: u64,
    /// At least one packet from this run arrived after concealment.
    pub packet_arrived: bool,
    /// Maximum observed arrival delay past that packet's concealed playout time.
    /// None means no arrival observed, not proof of permanent loss.
    pub arrival_lateness_ms: Option<f64>,
    pub target_ms: f64,
    /// Largest increment learned from this event, before the target's cap.
    pub growth_ms: f64,
    pub rtt_ms: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    /// First incident and newest 63, in order. Storage is reserved at construction.
    pub incidents: Vec<ConcealmentIncident>,
    pub concealment_events: u64,
    pub concealment_floor_ms: f64,
    pub buffer_depth_frames: u64,
    pub buffer_depth_ms: f64,
    /// Live/Watch: scheduled source time minus the rendered cursor. This
    /// follows actual playout, even while a new target is still being chased.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_ms: Option<f64>,
    pub target_ms: f64,
    pub required_ms: f64,
    pub ceiling_ms: f64,
    pub ceiling_exceeded: bool,
    pub ceiling_reason: Option<String>,
    pub lateness_p50_ms: f64,
    pub lateness_p95_ms: f64,
    pub lateness_p99_ms: f64,
    pub lateness_p999_ms: f64,
    pub max_lateness_ms: f64,
    pub received_packets: u64,
    pub late_packets: u64,
    pub lost_packets: u64,
    pub recovered_packets: u64,
    pub concealed_packets: u64,
    /// Missing source frames requested, including repeated filter support.
    pub concealed_frames: u64,
    /// Live resampling: number of distinct output frames whose interpolation
    /// window intersects unavailable audio, plus counted refill silence. This
    /// is an upper bound on affected output, not an audibility judgement.
    pub affected_output_frames: u64,
    pub duplicate_packets: u64,
    pub reordered_packets: u64,
    pub malformed_packets: u64,
    pub foreign_packets: u64,
    pub overflow_packets: u64,
    pub underruns: u64,
    /// Present-tense warning, independent of cumulative Inspector totals.
    pub gap_recent: bool,
    pub digital_corrections: u64,
    pub quiet_corrections: u64,
    pub forced_corrections: u64,
    pub inserted_frames: u64,
    pub removed_frames: u64,
    pub resampled_frames: u64,
    pub nack_requests: u64,
    pub estimated_clock_difference_ppm: f64,
    pub not_bit_exact: bool,
    pub clock_confidence_ppm: f64,
    pub reprimes: u64,
    pub resync_discarded_frames: u64,
    /// Unavailable at the first Live callback, not decoded and then dropped.
    pub startup_unavailable_frames: u64,
    /// Silence output during a measured Live refill. Included in
    /// concealed_frames and underruns, not counted as verified source.
    pub refill_frames: u64,
    pub refills: u64,
    pub burst_floor_ms: f64,
    pub negative_age_packets: u64,
    pub expired_resend_packets: u64,
    pub quantized_samples: u64,
    pub clipped_samples: u64,
    pub rendered_frames: u64,
    pub max_latency_ms: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionKind {
    DigitalSilence,
    QuietPassage,
    Forced,
}
#[derive(Clone, Debug, Serialize)]
pub struct Correction {
    pub output_frame: u64,
    pub source_frame: u64,
    pub offset: usize,
    /// Positive removes input frames, negative inserts output frames.
    pub delta_frames: i32,
    pub affected_frames: usize,
    pub crossfade_frames: usize,
    pub kind: CorrectionKind,
    pub depth_error_ms: f64,
    pub dropout_avoidance: bool,
}
#[derive(Clone, Debug)]
pub struct Crossfade {
    pub original_start: u64,
    pub mapped_start: u64,
    pub progress: usize,
    pub total: usize,
    pub offset: usize,
}
#[derive(Clone, Debug)]
pub struct RenderBlock {
    pub crossfade: Option<Crossfade>,
    pub samples: Vec<f32>,
    pub source_start: u64,
    pub source_fraction: f64,
    pub source_step: f64,
    pub correction: Option<Correction>,
    /// Concealed source ranges; exactness may be waived only for these ranges.
    pub concealed: Vec<(u64, usize)>,
    pub priming: bool,
}

/// One-millisecond histogram over a rolling ten-minute window. Updates are O(1).
struct Lateness {
    bins: Vec<u64>,
    points: VecDeque<(u64, usize)>,
    count: u64,
}
impl Lateness {
    fn new() -> Self {
        Self {
            bins: vec![0; 2002],
            points: VecDeque::new(),
            count: 0,
        }
    }
    fn add(&mut self, now: u64, ms: f64) {
        let bin = (ms.max(0.0).ceil() as usize).min(2001);
        self.bins[bin] += 1;
        self.count += 1;
        self.points.push_back((now, bin));
        self.expire(now);
    }
    fn expire(&mut self, now: u64) {
        while self
            .points
            .front()
            .is_some_and(|(t, _)| now.saturating_sub(*t) > 600_000_000_000)
        {
            let (_, b) = self.points.pop_front().unwrap();
            self.bins[b] -= 1;
            self.count -= 1;
        }
    }
    fn percentile(&self, p: f64) -> f64 {
        let rank = (self.count as f64 * p).ceil() as u64;
        let mut n = 0;
        for (i, b) in self.bins.iter().enumerate() {
            n += b;
            if n >= rank && rank > 0 {
                return i as f64;
            }
        }
        0.0
    }
}
pub struct Engine {
    config: Config,
    stats: Stats,
    packets: BTreeMap<u64, Packet>,
    seen: BTreeSet<u64>,
    nacked: BTreeMap<u64, (u64, u64)>,
    lost: BTreeSet<u64>,
    cursor: f64,
    source_origin: u64,
    highest_end: u64,
    highest_seq: Option<u64>,
    first_arrival: Option<u64>,
    end: Option<u64>,
    started: bool,
    lateness: Lateness,
    bursts: live::Bursts,
    last_adapt: u64,
    last_incident: u64,
    clean_after_gap: u64,
    last_shrink: u64,
    clock: SourceClock,
    render_anchor: Option<(u64, u64)>,
    last_correction: Option<u64>,
    pending_fade: Option<(Crossfade, Vec<f32>)>,
    planned: Option<(u64, usize, CorrectionKind)>,
    last_packet_ns: Option<u64>,
    forced_active: bool,
    last_render_ns: Option<u64>,
    rtt_ms: f64,
    gap_floor_until: u64,
    gap_floor_source: u64,
    gap_floor_lateness_ms: Option<f64>,
}
impl Engine {
    pub fn new(config: Config) -> Result<Self, String> {
        frames_per_packet(config.format)?;
        let d = config.drift;
        let positive = [
            config.margin_ms,
            config.stable_seconds,
            config.shrink_step_ms,
            config.capacity_ms,
            config.nack_interval_ms,
            d.listen_soft_ms,
            d.listen_hard_ms,
            d.watch_soft_ms,
            d.watch_hard_ms,
            d.digital_threshold_ms,
            d.correction_ms,
            d.crossfade_ms,
        ];
        if positive.iter().any(|x| !x.is_finite() || *x <= 0.0)
            || d.listen_hard_ms < d.listen_soft_ms
            || d.watch_hard_ms < d.watch_soft_ms
            || !d.quiet_peak.is_finite()
            || d.quiet_peak < 0.0
            || config.capacity_ms < config.profile.start_ms()
        {
            return Err("invalid playout limits".into());
        }
        let target = config
            .initial_target_ms
            .unwrap_or(config.profile.start_ms());
        let minimum = if config.local { 2. } else { 8. };
        if !target.is_finite() || target < minimum || target > config.capacity_ms {
            return Err("invalid initial target".into());
        }
        let target = target.max(if config.local {
            minimum
        } else if config.profile == Profile::Listen {
            500.0
        } else {
            8.0
        });
        Ok(Self {
            stats: Stats {
                incidents: Vec::with_capacity(64),
                target_ms: target,
                ceiling_ms: config.profile.ceiling_ms(),
                ..Stats::default()
            },
            config,
            packets: BTreeMap::new(),
            seen: BTreeSet::new(),
            nacked: BTreeMap::new(),
            lost: BTreeSet::new(),
            cursor: 0.0,
            source_origin: 0,
            highest_end: 0,
            highest_seq: None,
            first_arrival: None,
            end: None,
            started: false,
            lateness: Lateness::new(),
            bursts: live::Bursts::default(),
            last_adapt: 0,
            last_incident: 0,
            clean_after_gap: 0,
            last_shrink: 0,
            clock: SourceClock::default(),
            render_anchor: None,
            last_correction: None,
            pending_fade: None,
            planned: None,
            last_packet_ns: None,
            forced_active: false,
            last_render_ns: None,
            rtt_ms: 0.0,
            gap_floor_until: 0,
            gap_floor_source: 0,
            gap_floor_lateness_ms: None,
        })
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn stats(&self) -> Stats {
        self.stats.clone()
    }
    pub fn stats_ref(&self) -> &Stats {
        &self.stats
    }
    pub fn source_position(&self) -> u64 {
        self.cursor as u64
    }
    /// A supervised new capture epoch from the same authenticated peer.
    /// The discontinuity is counted; callers must not silently waive verification.
    pub fn restart_stream(&mut self, stream_id: u64) {
        self.clear_protection();
        self.stats.reprimes += 1;
        self.stats.resync_discarded_frames += self.cursor as u64;
        self.config.stream_id = stream_id;
        self.stats.held_ms = None;
        self.cursor = 0.0;
        self.source_origin = 0;
        self.packets.clear();
        self.seen.clear();
        self.nacked.clear();
        self.lost.clear();
        self.highest_end = 0;
        self.highest_seq = None;
        self.first_arrival = None;
        self.end = None;
        self.started = false;
        self.clock = SourceClock::default();
        self.render_anchor = None;
        self.pending_fade = None;
        self.planned = None;
        self.last_packet_ns = None;
        self.forced_active = false;
    }
    pub fn set_end(&mut self, total: u64) {
        self.end = Some(total);
    }
    pub fn finished(&self) -> bool {
        self.end.is_some_and(|end| self.cursor >= end as f64)
    }
    /// Feed raw frames without encoding, packetization wait, sequence recovery
    /// or a socket. Partial storage blocks are extended in place, preserving
    /// every f32 bit; render uses the same drift/crossfade policy as remote IO.
    pub fn receive_local(&mut self, samples: &[f32], now_ns: u64) -> Result<(), String> {
        if !self.config.local {
            return Err("Raw local input requires a local playout configuration.".into());
        }
        let channels = self.config.format.channels as usize;
        if !samples.len().is_multiple_of(channels) || samples.iter().any(|s| !s.is_finite()) {
            return Err("Local capture returned invalid audio frames.".into());
        }
        if samples.is_empty() {
            return Ok(());
        }
        if (self.highest_end.saturating_sub(self.cursor as u64) + (samples.len() / channels) as u64)
            as f64
            > self.rate() * 0.5
        {
            return Err("The local output cannot keep up; playback is being restored.".into());
        }
        self.first_arrival.get_or_insert(now_ns);
        self.last_packet_ns = Some(now_ns);
        self.clock
            .observe_local(self.highest_end as f64 / self.rate(), now_ns as f64 / 1e9);
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let mut remaining = samples;
        while !remaining.is_empty() {
            let sequence = self.highest_end / width;
            let count = remaining
                .len()
                .min((width - self.highest_end % width) as usize * channels);
            let packet = self.packets.entry(sequence).or_insert_with(|| Packet {
                stream_id: self.config.stream_id,
                sequence,
                sample_position: sequence * width,
                format: self.config.format,
                capture_ns: now_ns,
                retransmitted: false,
                samples: Vec::with_capacity(width as usize * channels),
            });
            packet.samples.extend_from_slice(&remaining[..count]);
            self.highest_end += (count / channels) as u64;
            remaining = &remaining[count..];
        }
        Ok(())
    }

    /// `age_ms` is one-way age from the NTP estimate, not interarrival jitter.
    pub fn receive(&mut self, p: Packet, now_ns: u64, age_ms: f64) {
        if p.stream_id != self.config.stream_id {
            self.stats.foreign_packets += 1;
            return;
        }
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        if p.format != self.config.format
            || p.frames() == 0
            || p.frames() > width as usize
            || !p
                .samples
                .len()
                .is_multiple_of(self.config.format.channels as usize)
            || p.sequence.checked_mul(width) != Some(p.sample_position)
            || p.sample_position.checked_add(p.frames() as u64).is_none()
            || p.samples.iter().any(|s| !s.is_finite())
            || !age_ms.is_finite()
        {
            self.stats.malformed_packets += 1;
            return;
        }
        self.first_arrival.get_or_insert(now_ns);

        let packet_end = p.sample_position + p.frames() as u64;
        // A new capture epoch or a stalled worker must recover without a hidden jump.
        let restart = self
            .last_packet_ns
            .is_some_and(|t| now_ns.saturating_sub(t) > 2_000_000_000)
            && (packet_end <= self.cursor as u64
                || p.sample_position as f64
                    > self.cursor + self.config.capacity_ms * self.rate() / 1000.0);
        let stalled_render = self.started
            && self
                .last_render_ns
                .is_some_and(|t| now_ns.saturating_sub(t) > 2_000_000_000)
            && p.sample_position as f64
                > self.cursor + self.config.capacity_ms * self.rate() / 1000.0;
        if (!self.started
            && self.packets.is_empty()
            && p.sample_position as f64 > self.rate() * 2.0)
            || ((restart || stalled_render) && !p.retransmitted)
        {
            self.stats.reprimes += 1;
            self.clear_protection();
            self.stats.resync_discarded_frames += (self.cursor as u64).abs_diff(p.sample_position);
            self.cursor = p.sample_position as f64;
            self.source_origin = p.sample_position;
            self.packets.clear();
            self.seen.clear();
            self.nacked.clear();
            self.lost.clear();
            self.highest_seq = None;
            self.highest_end = p.sample_position;
            self.started = false;
            self.first_arrival = Some(now_ns);
            self.stats.held_ms = None;
            self.end = None;
            self.clock = SourceClock::default();
            self.render_anchor = None;
            self.pending_fade = None;
            self.planned = None;
        }
        if self.seen.contains(&p.sequence) {
            self.stats.duplicate_packets += 1;
            return;
        }
        if !p.retransmitted {
            self.clock
                .observe(p.sample_position as f64 / self.rate(), now_ns as f64 / 1e9);
            let jitter = ((now_ns as f64 / 1e9
                - self.clock.intercept
                - self.clock.slope * p.sample_position as f64 / self.rate())
                * 1000.0)
                .max(0.0);
            self.lateness.add(now_ns, jitter);
            self.stats.max_lateness_ms = self.stats.max_lateness_ms.max(jitter);
            if self.protecting_live() {
                self.bursts.observe(now_ns, jitter, self.config.margin_ms);
                self.stats.burst_floor_ms = self.bursts.floor;
                if self.bursts.floor > self.stats.target_ms {
                    self.grow(self.bursts.floor, now_ns);
                }
            } else if self.config.profile != Profile::Listen
                && jitter + self.config.margin_ms > self.stats.target_ms
            {
                // Video/game routes cannot wait for the once-a-second percentile
                // refresh after the first late original teaches us more slack.
                self.grow(jitter + self.config.margin_ms, now_ns);
            }
            if age_ms < 0.0 {
                self.stats.negative_age_packets += 1;
            }
        }
        self.observe_gap_arrival(&p, now_ns);
        self.last_packet_ns = Some(now_ns);
        if packet_end <= self.cursor as u64 {
            self.seen.insert(p.sequence);
            self.stats.late_packets += 1;
            self.adapt(now_ns);
            return;
        }
        if p.sample_position as f64 - self.cursor > self.config.capacity_ms * self.rate() / 1000.0 {
            self.stats.overflow_packets += 1;
            return;
        }
        if self.highest_seq.is_some_and(|h| p.sequence < h) {
            self.stats.reordered_packets += 1;
        }
        self.highest_seq = Some(self.highest_seq.unwrap_or(0).max(p.sequence));
        self.highest_end = self.highest_end.max(packet_end);
        if p.retransmitted && self.nacked.contains_key(&p.sequence) {
            self.stats.recovered_packets += 1;
        }
        self.nacked.remove(&p.sequence);
        self.seen.insert(p.sequence);
        self.stats.received_packets += 1;
        self.packets.insert(p.sequence, p);
        self.adapt(now_ns);
    }
    fn rate(&self) -> f64 {
        self.config.format.sample_rate as f64
    }
    fn protecting_live(&self) -> bool {
        self.config.live_protection && self.config.profile == Profile::Live && !self.config.local
    }
    fn clear_protection(&mut self) {
        if self.protecting_live() {
            self.bursts = live::Bursts::default();
            self.stats.burst_floor_ms = 0.;
            self.stats.target_ms = self
                .config
                .initial_target_ms
                .unwrap_or(self.config.profile.start_ms());
        }
    }
    fn grow(&mut self, required: f64, now: u64) {
        self.last_incident = now;
        self.stats.required_ms = self.stats.required_ms.max(required);
        let cap = match self.config.profile {
            Profile::Listen => 1500.0,
            Profile::Watch => 200.0,
            Profile::Live if self.protecting_live() => live::LIMIT_MS,
            Profile::Live => 60.0,
        };
        let target = required.min(cap).min(self.config.capacity_ms - 10.0);
        if target > self.stats.target_ms {
            self.stats.target_ms = target;
        }
        self.ceiling();
    }
    fn ceiling(&mut self) {
        // Listen may hold its safe startup until a quiet passage permits shrinking.
        // That held delay is not evidence that the network requires it.
        let required = if self.config.profile == Profile::Listen {
            self.stats.required_ms
        } else {
            self.stats
                .required_ms
                .max(self.stats.target_ms)
                .max(self.stats.held_ms.unwrap_or(0.))
        };
        self.stats.ceiling_exceeded = required > self.stats.ceiling_ms;
        self.stats.ceiling_reason = if self.stats.ceiling_exceeded
            && self.stats.concealment_floor_ms > self.stats.ceiling_ms
        {
            let arrival = self.gap_floor_lateness_ms.map_or_else(
                || "its missing packets have not yet been observed arriving".to_string(),
                |ms| format!("a missing packet arrived {ms:.0} ms after playout"),
            );
            Some(format!(
                "A gap at source frame {} raised Listen's safety floor to {:.0} ms: {}; {:.0} ms held now. Listen's usual limit is 500 ms.",
                self.gap_floor_source, self.stats.concealment_floor_ms, arrival, self.stats.target_ms
            ))
        } else if self.stats.ceiling_exceeded && self.stats.held_ms.is_some() {
            Some(format!(
                "{:.0} ms held against a {:.0} ms buffer target; {:?}'s ceiling is {:.0} ms.",
                self.stats.held_ms.unwrap_or_default(),
                self.stats.target_ms,
                self.config.profile,
                self.stats.ceiling_ms
            ))
        } else if self.stats.ceiling_exceeded {
            Some(format!(
                "Measured packet lateness needs {:.0} ms of safety buffer ({:.0} ms held); {:?}'s ceiling is {:.0} ms.",
                required,
                self.stats.target_ms,
                self.config.profile,
                self.stats.ceiling_ms
            ))
        } else {
            None
        };
    }
    fn adapt(&mut self, now: u64) {
        if self.config.local {
            return;
        }
        if now.saturating_sub(self.last_adapt) < 1_000_000_000 {
            return;
        }
        self.last_adapt = now;
        // Time passes even when packets don't. Stale first-window jitter
        // must not survive the ten-minute window while a source is quiet.
        self.lateness.expire(now);
        self.stats.lateness_p50_ms = self.lateness.percentile(0.5);
        self.stats.lateness_p95_ms = self.lateness.percentile(0.95);
        self.stats.lateness_p99_ms = self.lateness.percentile(0.99);
        self.stats.lateness_p999_ms = self.lateness.percentile(0.999);
        if now >= self.gap_floor_until {
            self.stats.concealment_floor_ms = 0.0;
        }
        self.stats.required_ms = (self.stats.lateness_p999_ms + self.config.margin_ms)
            .max(self.stats.concealment_floor_ms);
        if self.protecting_live() {
            // Long-window percentiles remain available in diagnostics, but
            // after a path improves let the bounded resampler drain surplus.
            let start = self
                .config
                .initial_target_ms
                .unwrap_or(self.config.profile.start_ms());
            let target = start.max(self.bursts.floor).min(self.config.capacity_ms);
            if target < self.stats.target_ms {
                self.stats.target_ms = target;
            }
        } else if self.stats.required_ms > self.stats.target_ms {
            self.grow(self.stats.required_ms, now);
        }
        self.ceiling();
    }
    /// Local time remaining until this source packet reaches the device timeline.
    pub fn playout_remaining_ms(&self, sequence: u64, now: u64) -> f64 {
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let ahead = (sequence * width) as f64 - self.cursor;
        let prime = if self.started {
            0.0
        } else {
            self.stats.target_ms
                - now.saturating_sub(self.first_arrival.unwrap_or(now)) as f64 / 1e6
        };
        (prime + ahead / self.rate() * 1000.0).max(0.0)
    }
    /// Missing sequences are retried only while a round trip can still meet playout.
    pub fn nacks(&mut self, now: u64, rtt_ms: f64) -> Vec<u64> {
        if !self.config.profile.nack() || !rtt_ms.is_finite() {
            return vec![];
        }
        self.rtt_ms = rtt_ms.max(0.0);
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let first = self.cursor as u64 / width;
        let last = if let Some(end) = self.end {
            end.saturating_sub(1) / width
        } else {
            self.highest_seq.unwrap_or(0)
        };
        let mut out = vec![];
        for seq in first..=last.min(first + 511) {
            if self.packets.contains_key(&seq) {
                continue;
            }
            let until_ms = self.playout_remaining_ms(seq, now);
            if until_ms < rtt_ms.max(0.0) + 2.0 {
                continue;
            }
            if self.nacked.get(&seq).is_some_and(|(t, _)| {
                now.saturating_sub(*t)
                    < (self.config.nack_interval_ms.max(rtt_ms * 1.5) * 1e6) as u64
            }) {
                continue;
            }
            let attempts = self.nacked.get(&seq).map_or(1, |(_, n)| n + 1);
            self.nacked.insert(seq, (now, attempts));
            out.push(seq);
            if out.len() == 128 {
                break;
            }
        }
        self.stats.nack_requests += out.len() as u64;
        out
    }
    fn shrink_floor_ms(&self) -> f64 {
        if self.config.local {
            return self.config.initial_target_ms.unwrap_or(4.);
        }
        self.stats
            .required_ms
            .max(if self.config.profile == Profile::Listen {
                500.0
            } else {
                8.0
            })
    }
    fn gap_growth(&mut self, required: f64, source: u64, late: Option<f64>, now: u64) {
        if self.config.local || self.config.profile != Profile::Listen {
            return;
        }
        let required = required.min(1500.0).min(self.config.capacity_ms - 10.0);
        if required >= self.stats.concealment_floor_ms {
            self.stats.concealment_floor_ms = required;
            self.gap_floor_source = source;
            self.gap_floor_lateness_ms = late;
        }
        self.gap_floor_until = now.saturating_add(600_000_000_000);
        self.grow(self.stats.concealment_floor_ms, now);
    }
    fn observe_gap_arrival(&mut self, packet: &Packet, now: u64) {
        let rate = self.rate();
        let mut growth = None;
        for incident in &mut self.stats.incidents {
            if incident.stream_id != packet.stream_id
                || packet.sample_position + packet.frames() as u64 <= incident.source_frame
                || packet.sample_position >= incident.source_frame + incident.frames
            {
                continue;
            }
            let offset = packet.sample_position.saturating_sub(incident.source_frame);
            let deadline = incident
                .output_time_ns
                .saturating_add((offset as f64 / rate * 1e9) as u64);
            let late = now.saturating_sub(deadline) as f64 / 1e6;
            incident.packet_arrived = true;
            incident.arrival_lateness_ms =
                Some(incident.arrival_lateness_ms.unwrap_or(0.0).max(late));
            // Only add the newly learned part of this event's increment. A
            // different gap may already have raised the target in the meantime.
            let late = incident.arrival_lateness_ms.unwrap();
            // Only Listen applies the 100 ms concealment floor. Live and
            // Watch already reacted to this packet's jitter on arrival.
            if self.config.profile != Profile::Listen {
                continue;
            }
            let learned = (late + 50.0).max(100.0);
            let extra = (learned - incident.growth_ms).max(0.0);
            incident.growth_ms = incident.growth_ms.max(learned);
            if growth.is_none_or(|(value, _, _, _)| extra >= value) {
                growth = Some((
                    extra,
                    incident.source_frame,
                    late,
                    incident.target_ms + incident.growth_ms,
                ));
            }
        }
        if let Some((extra, source, late, event_floor)) = growth {
            let required = if extra > 0.0 {
                self.stats.target_ms + extra
            } else {
                self.stats.concealment_floor_ms
            };
            self.gap_growth(required.max(event_floor), source, Some(late), now);
        }
    }
    fn record_gap(&mut self, pos: u64, frames: usize, start: u64, now: u64) {
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let output = self.stats.rendered_frames + pos.saturating_sub(start);
        let attempts = if self.lost.contains(&(pos / width)) {
            0
        } else {
            self.nacked.get(&(pos / width)).map_or(0, |(_, n)| *n)
        };
        if let Some(last) = self.stats.incidents.last_mut().filter(|last| {
            last.stream_id == self.config.stream_id
                && last.source_frame + last.frames == pos
                && last.output_frame + last.frames == output
        }) {
            last.frames += frames as u64;
            last.nack_attempts += attempts;
            return;
        }
        self.stats.concealment_events += 1;
        let incident = ConcealmentIncident {
            id: self.stats.concealment_events,
            stream_id: self.config.stream_id,
            output_time_ns: now + (pos.saturating_sub(start) as f64 / self.rate() * 1e9) as u64,
            output_frame: output,
            source_frame: pos,
            frames: frames as u64,
            nack_attempts: attempts,
            packet_arrived: false,
            arrival_lateness_ms: None,
            target_ms: self.stats.target_ms,
            growth_ms: if self.config.profile == Profile::Listen {
                100.0
            } else {
                0.0
            },
            rtt_ms: self.rtt_ms,
        };
        self.gap_growth(incident.target_ms + incident.growth_ms, pos, None, now);
        // No new log storage is allocated by render, even on an unbounded run.
        if self.stats.incidents.len() == 64 {
            self.stats.incidents.remove(1);
        }
        self.stats.incidents.push(incident);
    }
    /// Copy source ranges without releasing packets. Missing frames are digital concealment.
    fn source(&self, start: u64, frames: usize) -> (Vec<f32>, Vec<(u64, usize)>) {
        let ch = self.config.format.channels as usize;
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let mut out = vec![0.0; frames * ch];
        let mut missing = vec![];
        let mut done = 0;
        while done < frames {
            let pos = start + done as u64;
            let seq = pos / width;
            let offset = (pos % width) as usize;
            let n = (width as usize - offset).min(frames - done);
            if let Some(p) = self.packets.get(&seq) {
                let available = p.frames().saturating_sub(offset).min(n);
                if available > 0 {
                    out[done * ch..(done + available) * ch]
                        .copy_from_slice(&p.samples[offset * ch..(offset + available) * ch]);
                }
                if available < n {
                    missing.push((pos + available as u64, n - available));
                }
            } else {
                missing.push((pos, n));
            }
            done += n;
        }
        (out, missing)
    }
    pub fn render(&mut self, frames: usize, now: u64) -> RenderBlock {
        let ch = self.config.format.channels as usize;
        let start = self.cursor as u64;
        let empty = || RenderBlock {
            crossfade: None,
            samples: vec![],
            source_start: start,
            source_fraction: 0.0,
            source_step: 1.0,
            correction: None,
            concealed: vec![],
            priming: false,
        };
        if frames == 0 || self.finished() {
            return empty();
        }
        self.adapt(now);
        if !self.started {
            if self
                .first_arrival
                // Measured jitter is computed in floating-point seconds:
                // a 16 ms deadline can become 16.000000000000007 ms.
                // Compare at clock resolution instead of delaying a callback.
                .is_none_or(|t| now.saturating_sub(t) < (self.stats.target_ms * 1e6).round() as u64)
            {
                let mut b = empty();
                b.samples = vec![0.0; frames * ch];
                b.priming = true;
                return b;
            }
            self.started = true;
            // Wait out the normal priming window so a reordered first packet
            // can still win. Only skip frames we have never received; this
            // cannot move a running cursor or discard part of a received packet.
            if self.config.live_join && self.config.profile == Profile::Live && !self.config.local {
                if let Some((_, first)) = self.packets.first_key_value() {
                    let missing = first.sample_position.saturating_sub(start);
                    if missing != 0 {
                        self.stats.startup_unavailable_frames += missing;
                        self.source_origin = first.sample_position;
                        self.cursor = self.source_origin as f64;
                    }
                }
            }
            self.last_render_ns = Some(now);
            self.render_anchor = Some((now, self.stats.rendered_frames));
            if (self.config.local || self.config.profile == Profile::Listen) && self.clock.ready() {
                // Priming waited from the first arrival. Once later packets have
                // established the lower envelope, that wait may have left extra
                // depth. Hold it instead of splicing harmless startup delay away.
                // Use the source timeline, not the jittery end of the packet queue.
                let depth =
                    (self.clock.position(now as f64 / 1e9) - self.cursor / self.rate()) * 1000.0;
                self.stats.target_ms = self
                    .stats
                    .target_ms
                    .max(depth.min(1500.0).min(self.config.capacity_ms - 10.0));
                self.ceiling();
            }
        }
        let start = self.cursor as u64;
        let frames = self
            .end
            .map_or(frames, |e| frames.min(e.saturating_sub(start) as usize));
        if frames == 0 {
            return empty();
        }
        // Timeline depth counts packets held behind gaps, as in the donor receiver.
        let raw_depth = (self.highest_end as f64 - self.cursor).max(0.0) / self.rate() * 1000.0;
        let _dt = self
            .last_render_ns
            .map_or(frames as f64 / self.rate(), |t| {
                now.saturating_sub(t) as f64 / 1e9
            })
            .max(1e-6);
        self.last_render_ns = Some(now);
        self.stats.buffer_depth_ms = raw_depth;
        self.stats.buffer_depth_frames = (raw_depth * self.rate() / 1000.0) as u64;
        if !self.config.local && self.config.profile != Profile::Listen && self.clock.ready() {
            // Compare on the receiver's timeline. Queue depth on its own
            // falls during a burst of late packets even if playout hasn't
            // moved. The target can also be far below a late control offer.
            let held = (self.clock.position(now as f64 / 1e9) - self.cursor / self.rate()) * 1000.;
            self.stats.held_ms = Some(held.clamp(0., self.config.capacity_ms));
        }
        if self.protecting_live() && self.end.is_none() {
            // Raising a target alone cannot help the next burst: at 1000
            // ppm we gain only 1 ms/s. Hold at an *already dry* edge, never
            // in the middle of good audio. The cursor doesn't consume or skip
            // source samples. Bound the hold and count the real output gap.
            let held = self.stats.held_ms.unwrap_or(live::LIMIT_MS);
            let floor = self.bursts.floor.min(self.stats.target_ms);
            let dry =
                self.highest_end <= start.saturating_add((frames + resample::HALF + 1) as u64);
            if !self.bursts.holding
                && dry
                && floor > held + 4.
                && self
                    .bursts
                    .last_hold
                    .is_none_or(|t| now.saturating_sub(t) > 350_000_000)
            {
                self.bursts.holding = true;
                self.bursts.last_hold = Some(now);
                self.stats.refills += 1;
            }
            if self.bursts.holding {
                if held < floor
                    && self
                        .bursts
                        .last_hold
                        .is_some_and(|t| now.saturating_sub(t) < 128_000_000)
                {
                    self.stats.refill_frames += frames as u64;
                    self.stats.gap_recent = true;
                    self.clean_after_gap = 0;
                    self.stats.concealed_frames += frames as u64;
                    self.stats.affected_output_frames += frames as u64;
                    self.stats.underruns += 1;
                    self.last_incident = now;
                    self.render_anchor = Some((now, self.stats.rendered_frames));
                    self.stats.estimated_clock_difference_ppm = 0.;
                    let mut b = empty();
                    b.samples = vec![0.; frames * ch];
                    b.priming = true;
                    return b;
                }
                self.bursts.holding = false;
            }
        }
        // Scheduled source position, not queue depth: a stall cannot become drift.
        let desired = if self.clock.ready() {
            self.clock
                .position(now as f64 / 1e9 - self.stats.target_ms / 1000.0)
                * self.rate()
        } else {
            self.cursor
        };
        if now.saturating_sub(self.last_incident) as f64 / 1e9 >= self.config.stable_seconds
            && now.saturating_sub(self.last_shrink) as f64 / 1e9 >= self.config.stable_seconds
            && self.stats.target_ms > self.shrink_floor_ms()
        {
            let (probe, missing) = self.source(start, frames);
            if missing.is_empty() && probe.iter().all(|s| s.abs() < self.config.drift.quiet_peak) {
                self.stats.target_ms =
                    (self.stats.target_ms - self.config.shrink_step_ms).max(self.shrink_floor_ms());
                self.last_shrink = now;
                self.ceiling();
            }
        }
        let error = (desired - self.cursor) / self.rate() * 1000.0;
        if let Some((t, rendered)) = self.render_anchor {
            let elapsed = now.saturating_sub(t) as f64 / 1e9;
            if elapsed > 30.0 {
                let device_rate = (self.stats.rendered_frames - rendered) as f64 / elapsed;
                self.stats.estimated_clock_difference_ppm =
                    (self.rate() / self.clock.slope / device_rate - 1.0) * 1e6;
            }
        }
        self.stats.clock_confidence_ppm = self.clock.confidence_ppm;
        let mut block = RenderBlock {
            crossfade: None,
            samples: vec![],
            source_start: start,
            source_fraction: self.cursor.fract(),
            source_step: 1.0,
            correction: None,
            concealed: vec![],
            priming: false,
        };
        let advance;
        if self.config.drift_mode == DriftMode::ContinuousResampling {
            // A delayed route offer can leave tens of ms of good audio
            // queued. A 10 ppm/ms servo takes ~100 s to drain even 63% of
            // the surplus. Use the existing speed budget for large *positive*
            // timeline errors. Leave one packet of slack, negative error,
            // local paths and clock tracking around the target alone.
            let catchup = if self.config.live_catchup
                && self.config.profile == Profile::Live
                && !self.config.local
            {
                (error - 4.).max(0.) * 80.
            } else {
                0.
            };
            let ppm = (self.stats.estimated_clock_difference_ppm + error * 10.0 + catchup)
                .clamp(-1000.0, 1000.0);
            let step = 1.0 + ppm / 1e6;
            block.source_step = step;
            let history = start
                .saturating_sub(self.source_origin)
                .min((resample::HALF - 1) as u64) as usize;
            let needed =
                (block.source_fraction + frames as f64 * step).ceil() as usize + resample::HALF + 1;
            let (source, missing) = self.source(start - history as u64, needed + history);
            block.concealed = missing;
            block.samples = Vec::with_capacity(frames * ch);
            for i in 0..frames {
                let x = block.source_fraction + i as f64 * step;
                let ix = x as usize;
                let weights = resample::weights(x - x.floor());
                for c in 0..ch {
                    let mut value = 0.0f32;
                    for (k, w) in weights.iter().enumerate() {
                        let index = ix as isize + history as isize + k as isize - 31;
                        if index >= 0 {
                            value += source[index as usize * ch + c] * w;
                        }
                    }
                    block.samples.push(value);
                }
            }
            advance = frames as f64 * step;
            self.stats.resampled_frames += frames as u64;
            self.stats.not_bit_exact = true;
        } else {
            let (soft, hard) = self.config.drift.limits(self.config.profile);
            let fade = (self.rate()
                * if self.config.local {
                    self.config.drift.crossfade_ms / 1000.
                } else if self.config.profile == Profile::Listen {
                    0.010
                } else {
                    0.003
                })
            .round() as usize;
            let search = (self.rate()
                * if self.config.local {
                    0.003
                } else if self.config.profile == Profile::Listen {
                    0.050
                } else {
                    0.015
                })
            .round() as usize;
            // The source cursor may revisit retained history for an insertion.
            // A multi-callback fade makes ten-ms splices independent of callback size.
            let max_delta = ((self.rate() * self.config.drift.correction_ms / 1000.0) as usize)
                .min(
                    (self.rate()
                        * if !self.config.local && self.config.profile == Profile::Listen {
                            0.010
                        } else {
                            0.003
                        }) as usize,
                )
                .max(1);
            let imminent =
                error < 0.0 && raw_depth < (fade + frames * 2) as f64 / self.rate() * 1000.0;
            let safety_hard = if error < 0.0 {
                hard.min(
                    (self.stats.target_ms - (fade + frames) as f64 / self.rate() * 1000.0).max(1.0),
                )
            } else {
                hard
            };
            if error.abs() <= soft {
                self.forced_active = false;
            }
            if error.abs() >= safety_hard {
                self.forced_active = true;
            }
            let cooldown = self
                .last_correction
                .is_none_or(|t| now.saturating_sub(t) >= 10_000_000_000);
            let near_end = self.end.is_some_and(|e| {
                self.highest_end >= e
                    && e.saturating_sub(start)
                        < (self.stats.target_ms * self.rate() / 1000.0) as u64
            });
            let will_search = self.planned.is_none()
                && self.pending_fade.is_none()
                && !near_end
                && self.config.drift_mode == DriftMode::Hybrid
                && error.abs() >= self.config.drift.digital_threshold_ms;
            let fetch_frames = if will_search {
                frames + search + max_delta + fade
            } else if let Some((at, mag, _)) = self.planned {
                if at < start + frames as u64 && error > 0.0 {
                    frames + mag
                } else {
                    frames
                }
            } else {
                frames
            };
            let (source, missing) = self.source(start, fetch_frames);
            if will_search {
                let magnitude = ((error.abs() * self.rate() / 1000.0) as usize).min(max_delta);
                if magnitude > 0 {
                    let delta = if error > 0.0 {
                        magnitude as i32
                    } else {
                        -(magnitude as i32)
                    };
                    let history = if delta < 0 {
                        start.min(magnitude as u64) as usize
                    } else {
                        0
                    };
                    let historical = if history > 0 {
                        Some(self.source(start - history as u64, source.len() / ch + history))
                    } else {
                        None
                    };
                    let (probe, probe_missing) = historical
                        .as_ref()
                        .map_or((&source, &missing), |(s, m)| (s, m));
                    let probe_start = start - history as u64;
                    // Prefix counts make each window eligibility check O(1).
                    let mut nonzero = vec![0usize; probe.len() / ch + 1];
                    let mut loud = vec![0usize; probe.len() / ch + 1];
                    let (mut quiet_run, mut silent_run, mut longest_quiet, mut longest_silent) =
                        (0usize, 0usize, 0usize, 0usize);
                    for (i, frame) in probe.chunks_exact(ch).enumerate() {
                        nonzero[i + 1] = nonzero[i] + usize::from(frame.iter().any(|v| *v != 0.0));
                        loud[i + 1] = loud[i]
                            + usize::from(
                                frame
                                    .iter()
                                    .any(|v| v.abs() >= self.config.drift.quiet_peak),
                            );
                        silent_run = if nonzero[i + 1] == nonzero[i] {
                            silent_run + 1
                        } else {
                            0
                        };
                        quiet_run = if loud[i + 1] == loud[i] {
                            quiet_run + 1
                        } else {
                            0
                        };
                        longest_silent = longest_silent.max(silent_run);
                        longest_quiet = longest_quiet.max(quiet_run);
                    }
                    // Search lag as well as placement. A fixed ten-ms lag can put
                    // a sustained tone out of phase even at its quietest point.
                    // Keep >=75% of the requested change so matching cannot turn
                    // drift control into an endless series of one-frame edits.
                    let minimum = (magnitude * 3 / 4).max(1);
                    let mut best: Option<(usize, usize, f64, CorrectionKind)> = None;
                    let possible = longest_silent >= fade + minimum
                        || (cooldown && error.abs() >= soft && longest_quiet >= fade + minimum)
                        || ((cooldown && self.forced_active || imminent)
                            && error.abs() >= soft.min(safety_hard));
                    if possible {
                        for lag in (minimum..=magnitude).rev().step_by(4) {
                            let delta = if error > 0.0 {
                                lag as i32
                            } else {
                                -(lag as i32)
                            };
                            for offset in (lag.saturating_sub(history)..=search).step_by(48) {
                                let at = offset + history;
                                let mapped = (at as i64 + delta as i64) as usize;
                                let end = (at.max(mapped) + fade).min(probe.len() / ch);
                                if probe_missing.iter().any(|(s, n)| {
                                    *s < probe_start + end as u64
                                        && *s + *n as u64 > probe_start + at.min(mapped) as u64
                                }) {
                                    continue;
                                }
                                let silent = nonzero[end] == nonzero[at.min(mapped)];
                                let quiet = loud[end] == loud[at.min(mapped)];
                                let kind = if silent {
                                    Some(CorrectionKind::DigitalSilence)
                                } else if cooldown && error.abs() >= soft && quiet {
                                    Some(CorrectionKind::QuietPassage)
                                } else if (cooldown && self.forced_active || imminent)
                                    && error.abs() >= soft.min(safety_hard)
                                {
                                    Some(CorrectionKind::Forced)
                                } else {
                                    None
                                };
                                if let Some(kind) = kind {
                                    let score = (0..fade)
                                        .step_by(4)
                                        .flat_map(|i| (0..ch).map(move |c| (i, c)))
                                        .map(|(i, c)| {
                                            let d = probe[(at + i) * ch + c]
                                                - probe[(mapped + i) * ch + c];
                                            (d as f64).powi(2)
                                        })
                                        .sum::<f64>();
                                    let priority = |k| match k {
                                        CorrectionKind::DigitalSilence => 0,
                                        CorrectionKind::QuietPassage => 1,
                                        CorrectionKind::Forced => 2,
                                    };
                                    if best.is_none_or(|(_, _, v, k)| {
                                        priority(kind) < priority(k) || (kind == k && score < v)
                                    }) {
                                        best = Some((offset, lag, score, kind));
                                    }
                                }
                            }
                        }
                    }
                    if let Some((at, lag, _, kind)) = best {
                        self.planned = Some((start + at as u64, lag, kind));
                    }
                }
            }
            let mut advance_frames = frames as i64;
            block.samples = if source.len() == frames * ch {
                source
            } else {
                source[..frames * ch].to_vec()
            };
            // A pending emergency may no longer be an emergency after packets arrive.
            if self.planned.is_some_and(|(_, _, kind)| {
                kind != CorrectionKind::DigitalSilence && !cooldown && !imminent
            }) {
                self.planned = None;
            }
            if let Some((at, magnitude, kind)) = self
                .planned
                .filter(|(at, _, _)| *at < start + frames as u64)
            {
                self.planned = None;
                let offset = at.saturating_sub(start) as usize;
                let delta = if error > 0.0 {
                    magnitude as i32
                } else {
                    -(magnitude as i32)
                };
                let mapped = at.checked_add_signed(delta as i64).unwrap_or(at);
                let (a, ma) = self.source(at, fade);
                let (b, mb) = self.source(mapped, fade);
                if ma.is_empty()
                    && mb.is_empty()
                    && start.checked_add_signed(delta as i64).is_some()
                {
                    let samples = (0..fade)
                        .flat_map(|i| {
                            let a = &a;
                            let b = &b;
                            (0..ch).map(move |c| {
                                let w = 0.5
                                    - 0.5
                                        * (std::f32::consts::PI * (i + 1) as f32
                                            / (fade + 1) as f32)
                                            .cos();
                                a[i * ch + c] * (1.0 - w) + b[i * ch + c] * w
                            })
                        })
                        .collect();
                    self.pending_fade = Some((
                        Crossfade {
                            original_start: at,
                            mapped_start: mapped,
                            progress: 0,
                            total: fade,
                            offset,
                        },
                        samples,
                    ));
                    block.correction = Some(Correction {
                        output_frame: self.stats.rendered_frames + offset as u64,
                        source_frame: at,
                        offset,
                        delta_frames: delta,
                        affected_frames: fade,
                        crossfade_frames: fade,
                        kind,
                        depth_error_ms: error,
                        dropout_avoidance: imminent,
                    });
                    advance_frames += delta as i64;
                    self.last_correction = Some(now + (offset as f64 / self.rate() * 1e9) as u64);
                    if delta > 0 {
                        self.stats.removed_frames += magnitude as u64;
                    } else {
                        self.stats.inserted_frames += magnitude as u64;
                    }
                    match kind {
                        CorrectionKind::DigitalSilence => self.stats.digital_corrections += 1,
                        CorrectionKind::QuietPassage => self.stats.quiet_corrections += 1,
                        CorrectionKind::Forced => self.stats.forced_corrections += 1,
                    }
                    if kind != CorrectionKind::DigitalSilence {
                        self.stats.not_bit_exact = true;
                    }
                    let shifted_start = start.checked_add_signed(delta as i64).unwrap();
                    let (shifted, _) = self.source(shifted_start, frames);
                    block.samples[offset * ch..].copy_from_slice(&shifted[offset * ch..]);
                }
            }
            if let Some((mut info, samples)) = self.pending_fade.take() {
                let n = (info.total - info.progress).min(frames - info.offset);
                block.samples[info.offset * ch..(info.offset + n) * ch]
                    .copy_from_slice(&samples[info.progress * ch..(info.progress + n) * ch]);
                block.crossfade = Some(info.clone());
                info.progress += n;
                info.offset = 0;
                if info.progress < info.total {
                    self.pending_fade = Some((info, samples));
                }
            }
            advance = advance_frames as f64;
            block.concealed = missing
                .into_iter()
                .filter_map(|(s, n)| {
                    let end = (s + n as u64).min(start + advance as u64);
                    (s < end).then_some((s, end.saturating_sub(s) as usize))
                })
                .collect();
        }
        if let Some(end) = self.end {
            block.concealed = block
                .concealed
                .into_iter()
                .filter_map(|(s, n)| {
                    let stop = (s + n as u64).min(end);
                    (s < stop).then_some((s, stop.saturating_sub(s) as usize))
                })
                .collect();
        }
        if !block.concealed.is_empty() {
            self.stats.gap_recent = true;
            self.clean_after_gap = 0;
            if self.config.drift_mode == DriftMode::ContinuousResampling {
                self.stats.affected_output_frames += resample::affected(
                    start,
                    block.source_fraction,
                    block.source_step,
                    frames,
                    &block.concealed,
                );
            }
            self.stats.underruns += 1;
            for &(pos, n) in &block.concealed {
                self.stats.concealed_frames += n as u64;
                let width = frames_per_packet(self.config.format).unwrap() as u64;
                self.record_gap(pos, n, start, now);
                if self.lost.insert(pos / width) {
                    self.stats.lost_packets += 1;
                    self.stats.concealed_packets += 1;
                }
            }
            self.last_incident = now;
        } else if self.stats.gap_recent {
            // Count actual audio, not wall time. Sleep, a disconnected device
            // or a long pause must not qualify as successful recovery.
            self.clean_after_gap = self.clean_after_gap.saturating_add(frames as u64);
            self.stats.gap_recent =
                self.clean_after_gap < self.config.format.sample_rate as u64 * 5;
        }
        self.cursor += advance;
        self.stats.rendered_frames += frames as u64;
        self.stats.max_latency_ms = self.stats.max_latency_ms.max(raw_depth);
        let width = frames_per_packet(self.config.format).unwrap() as u64;
        let first = (self.cursor as u64).saturating_sub((self.rate() * 0.060) as u64) / width;
        while self
            .packets
            .first_key_value()
            .is_some_and(|(s, _)| *s < first)
        {
            self.packets.pop_first();
        }
        while self
            .seen
            .first()
            .is_some_and(|s| s.saturating_add(1024) < first)
        {
            self.seen.pop_first();
        }
        while self
            .lost
            .first()
            .is_some_and(|s| s.saturating_add(1024) < first)
        {
            self.lost.pop_first();
        }
        self.nacked.retain(|s, _| *s >= first);
        block
    }
}
