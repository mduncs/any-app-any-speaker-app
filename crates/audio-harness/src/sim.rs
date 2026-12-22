//! Discrete-event network simulation; no wall-clock sleeps and no device opens.
use crate::*;
use audio_engine::{Config, Engine};
use audio_transport::{decode, frames_per_packet, Control, Datagram, Packet, ResendCache};
use std::{cmp::Ordering, collections::BinaryHeap};

#[derive(Clone, Debug)]
pub struct SimConfig {
    pub profile: Profile,
    pub seconds: f64,
    pub ppm: f64,
    pub loss: f64,
    pub reorder: f64,
    pub spike_ms: f64,
    pub seed: u64,
    pub preset: String,
    pub signal: SignalMode,
    pub disable_corrections: bool,
    pub startup_ms: Option<f64>,
}
impl Default for SimConfig {
    fn default() -> Self {
        Self {
            profile: Profile::Listen,
            seconds: 3600.0,
            ppm: 200.0,
            loss: 0.01,
            reorder: 0.05,
            spike_ms: 150.0,
            seed: 0x41415331,
            preset: "quiet".into(),
            signal: SignalMode::Music,
            disable_corrections: false,
            startup_ms: None,
        }
    }
}
struct Event {
    at: u64,
    id: u64,
    bytes: Vec<u8>,
    to_sender: bool,
}
impl PartialEq for Event {
    fn eq(&self, b: &Self) -> bool {
        self.at == b.at && self.id == b.id
    }
}
impl Eq for Event {}
impl PartialOrd for Event {
    fn partial_cmp(&self, b: &Self) -> Option<Ordering> {
        Some(self.cmp(b))
    }
}
impl Ord for Event {
    fn cmp(&self, b: &Self) -> Ordering {
        b.at.cmp(&self.at).then_with(|| b.id.cmp(&self.id))
    }
}
struct Network {
    events: BinaryHeap<Event>,
    seed: u64,
    next: u64,
    lost: u64,
    reordered: u64,
    loss: f64,
    reorder: f64,
    spike: f64,
    busy: bool,
    soak_stall: bool,
    startup_late: bool,
}
impl Network {
    fn unit(&mut self) -> f64 {
        self.seed = random(self.seed);
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }
    fn send(&mut self, now: u64, bytes: Vec<u8>, to_sender: bool) {
        if self.unit() < self.loss {
            self.lost += 1;
            return;
        }
        let mut delay = 4.0 + self.unit() * 8.0;
        if self.startup_late && !to_sender && now < 200_000_000 {
            delay += 130.0;
        }
        if self.unit() < self.reorder {
            delay += 12.0;
            self.reordered += 1;
        }
        if self.unit() < 0.02 {
            delay += self.unit() * self.spike;
        }
        if self.busy {
            // Correlated Wi-Fi backlog: packets drain together after 620 ms stalls.
            // A quarter of the run has 180-ms stalls; a rarer 600-ms stall
            // fits the observed p95/p99/p99.9 rather than independent packet spikes.
            let phase = (now as f64 / 1e9) % 33.3;
            delay = 13.0 + self.unit() * 8.0;
            if (3.0..11.325).contains(&phase) {
                let cycle = ((phase - 3.0) / 0.180).floor();
                delay += (3.0 + (cycle + 1.0) * 0.180 - phase) * 1000.0;
            }
            if (20.0..20.6).contains(&phase) {
                delay += (20.6 - phase) * 1000.0;
            }
        }
        if self.soak_stall {
            delay = 20.0;
            match decode(&bytes).expect("simulated encoded packet") {
                Datagram::Audio(p) if !p.retransmitted => {
                    let source_ms = p.sample_position as f64 / 48.0;
                    for onset in [600_000.0, 900_000.0] {
                        let phase = source_ms - onset;
                        if (0.0..16.0).contains(&phase) {
                            self.lost += 1;
                            return;
                        }
                        if (0.0..460.0).contains(&phase) {
                            delay += 460.0 - phase;
                        }
                    }
                }
                Datagram::Audio(p) => {
                    // Recovery RTT is 470 ms, asymmetrically split with the
                    // reverse path. A resend sent before its deadline can still
                    // arrive late: the sender only budgets its minimum RTT.
                    delay = 270.0 - (p.sequence % 4) as f64 * 90.0;
                }
                Datagram::Control(Control::NackTimed { packets, .. }) => {
                    // Saturated reverse direction: 200/290/380/470 ms.
                    delay = 200.0 + (packets[0].0 % 4) as f64 * 90.0;
                }
                _ => {}
            }
        }
        self.next += 1;
        self.events.push(Event {
            at: now + (delay * 1e6) as u64,
            id: self.next,
            bytes,
            to_sender,
        });
    }
}
pub fn run(c: SimConfig) -> Result<Report, String> {
    if !c.seconds.is_finite()
        || c.seconds <= 0.0
        || c.seconds > 86400.0
        || !c.ppm.is_finite()
        || c.ppm.abs() > 10000.0
        || !c.loss.is_finite()
        || !(0.0..=0.5).contains(&c.loss)
        || !c.reorder.is_finite()
        || !(0.0..=1.0).contains(&c.reorder)
        || !c.spike_ms.is_finite()
        || !(0.0..=1000.0).contains(&c.spike_ms)
    {
        return Err("invalid simulation duration or fault limits".into());
    }
    let signal = Signal {
        seed: c.seed,
        mode: c.signal,
        ..Signal::default()
    };
    let format = signal.format;
    let width = frames_per_packet(format)?;
    let rate = format.sample_rate as f64;
    let total = (c.seconds * rate).round() as u64;
    if !["quiet", "wifi-busy", "soak-stall", "soak-startup"].contains(&c.preset.as_str()) {
        return Err("preset must be quiet, wifi-busy, soak-stall or soak-startup".into());
    }
    let mut config = Config::new(c.profile, 1, format);
    config.initial_target_ms = c.startup_ms;
    if c.disable_corrections {
        config.drift_mode = audio_engine::DriftMode::Disabled;
    }
    let mut engine = Engine::new(config)?;
    let mut verifier = Verifier::new(signal, c.profile);
    verifier.observe_target(engine.stats().target_ms);
    verifier.set_end(total);
    verifier.clock_error_ppm = Some(c.ppm);
    let mut cache = ResendCache::new(512);
    let mut network = Network {
        events: BinaryHeap::new(),
        seed: c.seed,
        next: 0,
        lost: 0,
        reordered: 0,
        loss: c.loss,
        reorder: c.reorder,
        spike: c.spike_ms,
        busy: c.preset == "wifi-busy",
        soak_stall: c.preset == "soak-stall",
        startup_late: c.preset == "soak-startup",
    };
    let mut sequence = 0;
    let mut next_send = 0u64;
    let mut render_index = 0u64;
    let mut next_render = 0u64;
    let mut next_nack = 0u64;
    let mut latency_sum = 0.0;
    let mut latency_count = 0u64;
    let mut maximum_latency = 0.0f64;
    let mut expired_resends = 0;
    let render_period = width as f64 / rate / (1.0 + c.ppm / 1e6) * 1e9;
    let mut now;
    let deadline = ((c.seconds + 10.0) * 1e9) as u64;
    loop {
        let event_time = network.events.peek().map_or(u64::MAX, |e| e.at);
        now = next_send.min(next_render).min(next_nack).min(event_time);
        if now > deadline || engine.finished() {
            break;
        }
        if next_send == now {
            let pos = sequence * width as u64;
            if pos < total {
                let frames = width.min((total - pos) as usize);
                let packet = Packet {
                    stream_id: 1,
                    sequence,
                    sample_position: pos,
                    format,
                    capture_ns: now,
                    retransmitted: false,
                    samples: signal.frames(pos, frames),
                };
                let bytes = packet.encode()?;
                cache.insert(packet);
                network.send(now, bytes, false);
                sequence += 1;
                if sequence * width as u64 >= total {
                    engine.set_end(total);
                    next_send = u64::MAX;
                } else {
                    next_send = (sequence as f64 * width as f64 / rate * 1e9).round() as u64;
                }
            } else {
                next_send = u64::MAX;
                engine.set_end(total);
            }
        }
        while network.events.peek().is_some_and(|e| e.at == now) {
            let event = network.events.pop().unwrap();
            match decode(&event.bytes)? {
                Datagram::Audio(p) if !event.to_sender => {
                    let age = now.saturating_sub(p.capture_ns) as f64 / 1e6;
                    verifier.observe_source_end(p.sample_position + p.frames() as u64);
                    engine.receive(p, now, age);
                }
                Datagram::Control(Control::NackTimed { stream_id, packets }) if event.to_sender => {
                    for (seq, deadline) in packets {
                        if now + 12_000_000 >= deadline {
                            expired_resends += 1;
                            continue;
                        }
                        if let Some(p) = cache.get(stream_id, seq) {
                            network.send(now, p.encode()?, false);
                        }
                    }
                }
                _ => return Err("unexpected simulated datagram".into()),
            }
        }
        if next_nack == now {
            let nacks = engine.nacks(now, if c.preset == "soak-stall" { 45.0 } else { 24.0 });
            if !nacks.is_empty() {
                for batch in nacks.chunks(if c.preset == "soak-stall" { 1 } else { 64 }) {
                    network.send(
                        now,
                        Control::NackTimed {
                            stream_id: 1,
                            packets: batch
                                .iter()
                                .map(|&seq| {
                                    (
                                        seq,
                                        now + (engine.playout_remaining_ms(seq, now) * 1e6) as u64,
                                    )
                                })
                                .collect(),
                        }
                        .encode()?,
                        true,
                    );
                }
            }
            next_nack = now + 4_000_000;
        }
        if next_render == now {
            let block = engine.render(width, now);
            if !block.priming && !block.samples.is_empty() {
                let latency = (now as f64 / 1e6
                    - (block.source_start as f64 + block.source_fraction) / rate * 1000.0)
                    .max(0.0);
                latency_sum += latency;
                latency_count += 1;
                maximum_latency = maximum_latency.max(latency);
            }
            if c.profile == Profile::Listen {
                assert!(engine.stats().target_ms >= 500.0);
            }
            verifier.observe_target(engine.stats().target_ms);
            verifier.check(&block);
            render_index += 1;
            next_render = (render_index as f64 * render_period).round() as u64;
        }
    }
    verifier.finish(engine.source_position());
    let mut stats = engine.stats();
    stats.expired_resend_packets = expired_resends;
    let mut report = Report {
        mode: "sim".into(),
        profile: c.profile,
        seconds: c.seconds,
        clock_error_ppm: c.ppm,
        passed: false,
        ceiling_met: true,
        realtime_thread: false,
        sender_wakeup_ms: Some([0.0; 4]),
        rtt_percentiles_ms: if c.preset == "soak-stall" {
            None
        } else {
            Some([16.0; 4])
        },
        timing_attribution: format!(
            "Synthetic {} network; sender scheduling is exact.",
            c.preset
        ),
        reasons: vec![],
        estimated_latency_ms: if latency_count > 0 {
            Some(latency_sum / latency_count as f64)
        } else {
            None
        },
        maximum_estimated_latency_ms: Some(maximum_latency),
        stats,
        verification: verifier.result,
        clock_offset_ns: Some(0),
        clock_round_trip_ms: Some(if c.preset == "soak-stall" { 45.0 } else { 16.0 }),
        render_underruns: 0,
        injected_lost_packets: network.lost,
        injected_reorders: network.reordered,
    };
    report.evaluate();
    if !engine.finished() {
        report.passed = false;
        report
            .reasons
            .push("Simulation did not drain before its deadline.".into());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn four_packet_burst_recovers_after_nacks_and_resends_are_lost() {
        let signal = Signal::default();
        let mut config = Config::new(Profile::Listen, 1, signal.format);
        config.initial_target_ms = Some(700.0);
        let mut engine = Engine::new(config).unwrap();
        let mut verifier = Verifier::new(signal, Profile::Listen);
        let total = 96_000;
        verifier.set_end(total);
        let mut cache = ResendCache::new(512);
        let mut events = BinaryHeap::<Event>::new();
        let mut id = 0;
        let mut lost_nacks = 0;
        let mut lost_resends = 0;
        let mut attempts = [0; 4];
        // 26 ms RTT, four consecutive originals lost at 1 s. The same burst
        // drops NACKs until 1.1 s and resends until 1.2 s. The fourth request
        // is still lost, so recovery requires more than the former three tries.
        for ms in 0..3000u64 {
            let now = ms * 1_000_000;
            if ms < 2000 && ms % 4 == 0 {
                let seq = ms / 4;
                let packet = Packet {
                    stream_id: 1,
                    sequence: seq,
                    sample_position: seq * 192,
                    format: signal.format,
                    capture_ns: now,
                    retransmitted: false,
                    samples: signal.frames(seq * 192, 192),
                };
                cache.insert(packet.clone());
                if !(250..254).contains(&seq) {
                    id += 1;
                    events.push(Event {
                        at: now + 13_000_000,
                        id,
                        bytes: packet.encode().unwrap(),
                        to_sender: false,
                    });
                }
            }
            while events.peek().is_some_and(|event| event.at <= now) {
                let event = events.pop().unwrap();
                match decode(&event.bytes).unwrap() {
                    Datagram::Audio(packet) => {
                        if packet.sample_position + packet.frames() as u64 == total {
                            engine.set_end(total);
                        }
                        verifier
                            .observe_source_end(packet.sample_position + packet.frames() as u64);
                        let age = (now - packet.capture_ns) as f64 / 1e6;
                        engine.receive(packet, now, age);
                    }
                    Datagram::Control(Control::NackTimed { stream_id, packets }) => {
                        for (seq, deadline) in packets {
                            assert!(now + 15_000_000 < deadline);
                            let packet = cache
                                .get(stream_id, seq)
                                .expect("existing sender cache retains burst");
                            if ms < 1200 {
                                lost_resends += 1;
                            } else {
                                id += 1;
                                events.push(Event {
                                    at: now + 13_000_000,
                                    id,
                                    bytes: packet.encode().unwrap(),
                                    to_sender: false,
                                });
                            }
                        }
                    }
                    _ => panic!("unexpected burst-test control"),
                }
            }
            if ms >= 13 && ms % 4 == 0 {
                let nacks = engine.nacks(now, 26.0);
                if !nacks.is_empty() {
                    for &seq in &nacks {
                        assert!((250..254).contains(&seq));
                        attempts[(seq - 250) as usize] += 1;
                    }
                    if ms < 1100 {
                        lost_nacks += nacks.len();
                    } else {
                        let control = Control::NackTimed {
                            stream_id: 1,
                            packets: nacks
                                .into_iter()
                                .map(|seq| {
                                    (
                                        seq,
                                        now + (engine.playout_remaining_ms(seq, now) * 1e6) as u64,
                                    )
                                })
                                .collect(),
                        };
                        id += 1;
                        events.push(Event {
                            at: now + 13_000_000,
                            id,
                            bytes: control.encode().unwrap(),
                            to_sender: true,
                        });
                    }
                }
                if engine.finished() {
                    break;
                }
                let block = engine.render(192, now);
                verifier.check(&block);
            }
        }
        verifier.finish(engine.source_position());
        eprintln!("burst: attempts={attempts:?}, lost NACKs={lost_nacks}, lost resends={lost_resends}, recovered={}, concealed={}, verified={}, errors={}", engine.stats().recovered_packets, engine.stats().concealed_packets, verifier.result.checked_frames, verifier.result.errors);
        assert!(lost_nacks >= 8 && lost_resends >= 8);
        assert!(attempts.iter().all(|&count| count >= 5), "{attempts:?}");
        assert!(engine.finished());
        assert_eq!(engine.stats().recovered_packets, 4);
        assert_eq!(engine.stats().concealed_packets, 0);
        assert_eq!(verifier.result.checked_frames, total);
        assert_eq!(verifier.result.bit_exact_frames, total);
        assert_eq!(verifier.result.errors, 0, "{:?}", verifier.result.examples);
    }
    #[test]
    fn listen_recovers_loss_reorders_and_checks_samples() {
        let r = run(SimConfig {
            seconds: 12.0,
            ..SimConfig::default()
        })
        .unwrap();
        assert!(
            r.passed,
            "{} {:?} {:?}",
            r.summary(),
            r.reasons,
            r.verification.examples
        );
        assert!(r.injected_lost_packets > 0);
        assert!(r.stats.recovered_packets > 0);
        assert_eq!(r.stats.concealed_packets, 0);
    }
    #[test]
    fn listen_holds_safe_start_through_loud_music_without_splices() {
        let r = run(SimConfig {
            seconds: 35.0,
            ppm: 0.0,
            loss: 0.0,
            reorder: 0.0,
            spike_ms: 0.0,
            ..SimConfig::default()
        })
        .unwrap();
        assert!(r.passed && r.ceiling_met, "{:?}", r.reasons);
        assert!((700.0..712.0).contains(&r.stats.target_ms));
        assert!(r.stats.required_ms < 500.0);
        assert!(r.verification.corrections.is_empty());
        assert_eq!(r.verification.bit_exact_frames, 35 * 48_000);
    }
    #[test]
    fn live_verifies_interpolation_at_loss_edges_and_does_not_buffer_permanent_loss() {
        let r = run(SimConfig {
            profile: Profile::Live,
            seconds: 12.0,
            ..SimConfig::default()
        })
        .unwrap();
        assert!(!r.passed, "lossy Live must fail its concealment budget");
        assert_eq!(r.verification.errors, 0, "{:?}", r.verification.examples);
        assert!(r.stats.concealed_packets > 0);
        assert!(r.stats.target_ms < 250.0);
    }
}

#[cfg(test)]
mod negative_drift_test {
    use super::*;
    #[test]
    fn disabling_corrections_fails_before_the_delay_ceiling_is_missed() {
        let r = run(SimConfig {
            seconds: 1100.0,
            ppm: -200.0,
            loss: 0.0,
            reorder: 0.0,
            spike_ms: 0.0,
            disable_corrections: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(r.verification.errors, 0);
        assert_eq!(r.stats.concealed_packets, 0);
        assert!(r.ceiling_met);
        assert!(!r.passed);
        assert!(r.reasons.iter().any(|s| s.contains("Net correction")));
    }
}

#[cfg(test)]
mod soak_tests {
    use super::*;
    #[test]
    fn stall_and_slow_reverse_nacks_teach_enough_delay_for_the_second_event() {
        let r = run(SimConfig {
            seconds: 910.0,
            ppm: 0.0,
            loss: 0.0,
            reorder: 0.0,
            spike_ms: 0.0,
            preset: "soak-stall".into(),
            ..Default::default()
        })
        .unwrap();
        eprintln!(
            "stall: {} incidents={:?} errors={:?}",
            r.summary(),
            r.stats.incidents,
            r.verification.examples
        );
        assert!(r.stats.concealed_packets > 0);
        assert!(r.stats.target_ms > 800.0);
        assert!(r
            .stats
            .incidents
            .iter()
            .all(|i| i.source_frame < 601 * 48_000));
        assert!(r.stats.incidents.iter().any(|i| i.packet_arrived));
        assert!(r.stats.recovered_packets >= 4);
        assert_eq!(r.verification.errors, 0, "{:?}", r.verification.examples);
        assert_eq!(r.verification.splice_quality_failures, 0);
        assert!(!r.passed && !r.ceiling_met);
        assert!(r.stats.ceiling_reason.as_ref().unwrap().contains("gap"));
    }
    #[test]
    fn calm_reverse_direction_holds_500_without_growth() {
        let r = run(SimConfig {
            seconds: 45.0,
            startup_ms: Some(500.0),
            signal: SignalMode::Music,
            ppm: 0.0,
            loss: 0.0,
            reorder: 0.0,
            spike_ms: 0.0,
            ..Default::default()
        })
        .unwrap();
        assert!(r.passed, "{:?}", r.reasons);
        assert!((500.0..512.0).contains(&r.stats.target_ms));
        assert_eq!(r.stats.concealment_events, 0);
    }
}

#[cfg(test)]
mod e6_tests {
    use super::*;

    // Keep these long cases in one test so they cannot run beside one another.
    #[test]
    fn listen_startup_and_hour_drift_regressions() {
        for (preset, seconds, ppm, signal, forced) in [
            ("soak-startup", 600.0, 20.0, SignalMode::Music, false),
            ("quiet", 3600.0, 20.0, SignalMode::Music, false),
            ("quiet", 3600.0, 200.0, SignalMode::Music, true),
            ("quiet", 3600.0, 20.0, SignalMode::Quiet, false),
        ] {
            let r = run(SimConfig {
                preset: preset.into(),
                seconds,
                ppm,
                signal,
                loss: 0.0,
                reorder: 0.0,
                spike_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
            eprintln!("E6 {preset} {seconds}s {ppm}ppm {signal:?}: {}; forced={} quiet={} target_change_frames={:.3}",
                r.summary(), r.stats.forced_corrections, r.stats.quiet_corrections,
                r.verification.target_change_frames);
            assert!(r.passed, "{:?} {:?}", r.reasons, r.verification.examples);
            assert_eq!(r.stats.concealed_packets, 0);
            assert_eq!(r.stats.forced_corrections > 0, forced);
            if preset == "soak-startup" {
                assert!((830.0..842.0).contains(&r.stats.target_ms));
                assert!(r.verification.target_change_frames >= 130.0 * 48.0);
            }
            if matches!(signal, SignalMode::Quiet) {
                assert!(r.stats.quiet_corrections > 0);
                assert!(r
                    .verification
                    .corrections
                    .iter()
                    .all(|c| c.kind == CorrectionKind::QuietPassage));
            } else if !forced {
                assert!(r.verification.corrections.is_empty());
            }
            for pair in r.verification.corrections.windows(2) {
                assert!(pair[1].output_frame - pair[0].output_frame >= 10 * 48_000);
            }
        }
    }
}
