//! Timer-paced real UDP. A backend can supply its device clock through `run_receive_with_backend`.
use crate::*;
use audio_engine::{Config, Engine};
use audio_transport::{
    decode, frames_per_packet, wall_ns, ClockEstimate, Control, Datagram, Packet, ResendCache,
    UdpPeer, MAX_DATAGRAM,
};
use audio_types::{Audibility, Backend, OutputId, RenderStream};
use std::{
    net::SocketAddr,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct UdpConfig {
    pub bind: SocketAddr,
    pub peer: SocketAddr,
    pub profile: Profile,
    pub seconds: f64,
    pub seed: u64,
    pub loopback: bool,
    pub signal: SignalMode,
    pub startup_ms: Option<f64>,
}
fn send_clock(peer: &UdpPeer) -> Result<(), String> {
    peer.send_control(&Control::ClockRequest { t1: wall_ns() })
        .map_err(|e| e.to_string())?;
    Ok(())
}
fn service_control(
    peer: &UdpPeer,
    c: Control,
    clock: &mut ClockEstimate,
) -> Result<Option<Control>, String> {
    match c {
        Control::ClockRequest { t1 } => {
            let t2 = wall_ns();
            peer.send_control(&Control::ClockReply {
                t1,
                t2,
                t3: wall_ns(),
            })
            .map_err(|e| e.to_string())?;
            Ok(None)
        }
        Control::ClockReply { t1, t2, t3 } => {
            clock.observe(t1, t2, t3, wall_ns());
            Ok(None)
        }
        other => Ok(Some(other)),
    }
}
fn open(c: &UdpConfig) -> Result<UdpPeer, String> {
    if !c.seconds.is_finite() || c.seconds <= 0.0 || c.seconds > 86400.0 {
        return Err("seconds must be between zero and 86400".into());
    }
    UdpPeer::bind(c.bind, c.peer, c.loopback).map_err(|e| e.to_string())
}
// Queue residence is not an expiry condition: Listen can still have hundreds
// of milliseconds to play. Keep the existing clock/flight-time deadline guard.
fn resend_deadline_expired(peer_now: u64, rtt_ns: u64, deadline: u64) -> bool {
    peer_now.saturating_add(rtt_ns / 2 + 2_000_000) >= deadline
}
pub fn run_send(c: UdpConfig) -> Result<Report, String> {
    let priority = crate::priority::Priority::enter();
    let peer = open(&c)?;
    let signal = Signal {
        seed: c.seed,
        mode: c.signal,
        ..Signal::default()
    };
    let format = signal.format;
    let width = frames_per_packet(format)?;
    let rate = format.sample_rate as f64;
    let total = (c.seconds * rate).round() as u64;
    let session = wall_ns();
    let stream_id = random(session);
    let mut cache = ResendCache::new(512);
    let mut clock = ClockEstimate::default();
    let mut buf = [0; MAX_DATAGRAM + 1];
    let opened = Instant::now();
    // Rendezvous before sending audio: both sockets have already sent Hello.
    let mut ready = false;
    let mut last_hello = Instant::now() - Duration::from_secs(1);
    while opened.elapsed() < Duration::from_secs(10) && (!ready || clock.samples == 0) {
        if last_hello.elapsed() >= Duration::from_millis(100) {
            peer.send_control(&Control::Hello)
                .map_err(|e| e.to_string())?;
            send_clock(&peer)?;
            last_hello = Instant::now();
        }
        while let Some(n) = peer.receive(&mut buf).map_err(|e| e.to_string())? {
            if let Ok(Datagram::Control(control)) = decode(&buf[..n]) {
                ready = true;
                service_control(&peer, control, &mut clock)?;
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    if clock.samples == 0 {
        return Err("Peer did not complete a clock exchange within 10 seconds.".into());
    }
    let started = Instant::now();
    let capture_start = wall_ns();
    let mut sequence = 0u64;
    let mut last_clock = Instant::now();
    let mut last_end = Instant::now() - Duration::from_secs(1);
    let mut wakeups = std::collections::BTreeMap::<u64, u64>::new();
    let mut sent = 0u64;
    let mut resends = 0u64;
    let mut expired_resends = 0;
    let mut quantized = 0;
    let mut clipped = 0;
    let mut tokens = 0.0f64;
    let mut token_time = Instant::now();
    // Resend traffic shares a 6 Mbit/s budget, below the worker's 10 Mbit/s limit.
    let mut resend_queue = std::collections::BTreeMap::new();
    while started.elapsed().as_secs_f64() < c.seconds + 1.0 {
        let now = started.elapsed().as_secs_f64();
        tokens = (tokens + token_time.elapsed().as_secs_f64() * 750_000.0).min(6000.0);
        token_time = Instant::now();
        while sequence * (width as u64) < total && now >= sequence as f64 * width as f64 / rate {
            let pos = sequence * width as u64;
            let frames = width.min((total - pos) as usize);
            let packet = Packet {
                stream_id,
                sequence,
                sample_position: pos,
                format,
                capture_ns: capture_start + (pos as f64 / rate * 1e9).round() as u64,
                retransmitted: false,
                samples: signal.frames(pos, frames),
            };
            let late = (started.elapsed().as_secs_f64() - pos as f64 / rate).max(0.0);
            *wakeups
                .entry((late * 1000.0).ceil().min(60000.0) as u64)
                .or_default() += 1;
            let (bytes, counts) = packet.encode_counted()?;
            quantized += counts.quantized_samples;
            clipped += counts.clipped_samples;
            if tokens < bytes.len() as f64 {
                break;
            }
            tokens -= bytes.len() as f64;
            peer.send(&bytes).map_err(|e| e.to_string())?;
            cache.insert(packet);
            sequence += 1;
            sent += 1;
        }
        while let Some(n) = peer.receive(&mut buf).map_err(|e| e.to_string())? {
            if let Ok(Datagram::Control(control)) = decode(&buf[..n]) {
                if let Some(control) = service_control(&peer, control, &mut clock)? {
                    let request = match control {
                        Control::NackTimed { stream_id, packets } => Some((stream_id, packets)),
                        _ => None,
                    };
                    if let Some((requested, packets)) = request.filter(|_| c.profile.nack()) {
                        for (seq, deadline) in packets {
                            if resend_queue.len() < 128 {
                                if let Some(p) = cache.get(requested, seq) {
                                    resend_queue
                                        .entry(seq)
                                        .and_modify(|(_, previous): &mut (Packet, u64)| {
                                            *previous = (*previous).max(deadline);
                                        })
                                        .or_insert((p, deadline));
                                }
                            }
                        }
                    }
                }
            }
        }
        while let Some((&seq, (p, deadline))) = resend_queue.first_key_value() {
            let peer_now = wall_ns().saturating_add_signed(clock.offset_ns);
            if resend_deadline_expired(peer_now, clock.round_trip_ns, *deadline) {
                resend_queue.pop_first();
                expired_resends += 1;
                continue;
            }
            let _ = seq;
            let bytes = p.encode()?;
            if tokens < bytes.len() as f64 {
                break;
            }
            tokens -= bytes.len() as f64;
            peer.send(&bytes).map_err(|e| e.to_string())?;
            resend_queue.pop_first();
            resends += 1;
        }
        if last_clock.elapsed() >= Duration::from_secs(1) {
            send_clock(&peer)?;
            peer.send_control(&Control::SenderTiming {
                wakeup_ns: wakeup_percentiles(&wakeups).map(|ms| (ms * 1e6) as u64),
            })
            .map_err(|e| e.to_string())?;
            last_clock = Instant::now();
        }
        if sequence * width as u64 >= total && last_end.elapsed() >= Duration::from_millis(50) {
            peer.send_control(&Control::End {
                stream_id,
                total_frames: total,
            })
            .map_err(|e| e.to_string())?;
            last_end = Instant::now();
        }
        thread::sleep(Duration::from_millis(1));
    }
    let stats = Stats {
        received_packets: sent,
        malformed_packets: peer.oversized_datagrams(),
        expired_resend_packets: expired_resends,
        quantized_samples: quantized,
        clipped_samples: clipped,
        recovered_packets: resends,
        ..Stats::default()
    };
    Ok(Report {
        mode: "send".into(),
        profile: c.profile,
        seconds: c.seconds,
        clock_error_ppm: 0.0,
        passed: sequence * width as u64 >= total,
        ceiling_met: true,
        realtime_thread: priority.active(),
        sender_wakeup_ms: Some(wakeup_percentiles(&wakeups)),
        rtt_percentiles_ms: clock.rtt_percentiles_ms(),
        timing_attribution: "Sender wake-up lateness includes scheduling and pacing; receiver compares it with arrival jitter and RTT.".into(),
        reasons: vec!["Sender only; the receiver report determines audio correctness.".into()],
        stats,
        verification: Verification::default(),
        clock_offset_ns: Some(clock.offset_ns),
        clock_round_trip_ms: Some(clock.round_trip_ns as f64 / 1e6),
        estimated_latency_ms: None,
        maximum_estimated_latency_ms: None,
        render_underruns: 0,
        injected_lost_packets: 0,
        injected_reorders: 0,
    })
}
pub fn run_receive(c: UdpConfig) -> Result<Report, String> {
    run_receiver(c, None)
}
/// Opens a backend's real RenderStream with DigitalSilence unconditionally.
/// The caller chooses an explicit output; no default device is changed.
pub fn run_receive_with_backend(
    c: UdpConfig,
    backend: &dyn Backend,
    output: &OutputId,
) -> Result<Report, String> {
    let render = backend
        .open_output(output, Format::DEFAULT, Audibility::DigitalSilence)
        .map_err(|e| e.to_string())?;
    run_receiver(c, Some(render))
}
fn run_receiver(c: UdpConfig, mut render: Option<Box<dyn RenderStream>>) -> Result<Report, String> {
    let priority = crate::priority::Priority::enter();
    let peer = open(&c)?;
    let signal = Signal {
        seed: c.seed,
        mode: c.signal,
        ..Signal::default()
    };
    let format = signal.format;
    let width = frames_per_packet(format)?;
    let rate = format.sample_rate as f64;
    if render.as_ref().is_some_and(|r| r.format() != format) {
        return Err(
            "RenderStream format differs from the source; rate conversion must be explicit.".into(),
        );
    }
    let mut engine: Option<Engine> = None;
    let mut end_total = None;
    let mut sender_wakeup = None;
    let mut last_audio = None;
    let (mut ring_write, mut ring_read) =
        audio_engine::ring::audio_ring(4096, format.channels as usize);
    let mut short_writes = 0;
    let mut verifier = Verifier::new(signal, c.profile);
    let mut clock = ClockEstimate::default();
    let opened = Instant::now();
    let mut first = None;
    let mut capture_epoch = None;
    let mut buf = [0; MAX_DATAGRAM + 1];
    let mut last_clock = Instant::now() - Duration::from_secs(1);
    let mut next_render = 0u64;
    let mut rendered_device = 0u64;
    let mut age_sum = 0.0;
    let mut age_count = 0u64;
    let mut max_age = 0.0f64;
    let mut last_nack = 0u64;
    // Pre-fill silence so the optional device clock can run throughout rendezvous.
    if let Some(r) = render.as_mut() {
        let zeros = vec![0.0; r.writable()];
        r.write(&zeros);
    }
    let initial_underruns = render.as_ref().map_or(0, |r| r.underruns());
    loop {
        let now = opened.elapsed().as_nanos() as u64;
        if opened.elapsed().as_secs_f64() > c.seconds + 15.0 {
            break;
        }
        if last_clock.elapsed() >= Duration::from_millis(if first.is_some() { 1000 } else { 100 }) {
            send_clock(&peer)?;
            peer.send_control(&Control::Hello)
                .map_err(|e| e.to_string())?;
            last_clock = Instant::now();
        }
        while let Some(n) = peer.receive(&mut buf).map_err(|e| e.to_string())? {
            let Ok(datagram) = decode(&buf[..n]) else {
                continue;
            };
            match datagram {
                Datagram::Control(control) => {
                    if let Control::SenderTiming { wakeup_ns } = control {
                        sender_wakeup = Some(wakeup_ns.map(|ns| ns as f64 / 1e6));
                        continue;
                    }
                    if let Some(Control::End {
                        stream_id,
                        total_frames,
                    }) = service_control(&peer, control, &mut clock)?
                    {
                        if let Some(e) = engine.as_mut() {
                            if e.config().stream_id == stream_id {
                                end_total = Some(total_frames);
                                e.set_end(total_frames);
                                verifier.set_end(total_frames);
                            }
                        }
                    }
                }
                Datagram::Audio(p) => {
                    last_audio = Some(now);
                    let age = clock.signed_age_ns(p.capture_ns, wall_ns());
                    // A clock sample is required before audio can enter a measured run.
                    let Some(age) = age else {
                        continue;
                    };
                    if p.format != format {
                        return Err(
                            "The harness expects 48 kHz stereo; received a different format."
                                .into(),
                        );
                    }
                    if engine.is_none() {
                        capture_epoch =
                            Some(p.capture_ns.saturating_sub(
                                (p.sample_position as f64 / rate * 1e9).round() as u64,
                            ));
                        let mut config = Config::new(c.profile, p.stream_id, p.format);
                        config.initial_target_ms = c.startup_ms;
                        engine = Some(Engine::new(config)?);
                        first = Some(now);
                        next_render = now;
                        rendered_device = render.as_ref().map_or(0, |r| r.frames_played());
                    }
                    if let Some(e) = engine.as_mut() {
                        if p.stream_id != e.config().stream_id
                            && p.sequence == 0
                            && !p.retransmitted
                        {
                            e.restart_stream(p.stream_id);
                            capture_epoch = Some(p.capture_ns);
                        }
                    }
                    verifier.observe_source_end(p.sample_position + p.frames() as u64);
                    engine.as_mut().unwrap().receive(p, now, age as f64 / 1e6);
                }
            }
        }
        if let Some(e) = engine.as_mut() {
            if now.saturating_sub(last_nack) >= 4_000_000 {
                let nacks = e.nacks(now, clock.round_trip_ns as f64 / 1e6);
                if !nacks.is_empty() {
                    let wall = wall_ns();
                    for batch in nacks.chunks(64) {
                        peer.send_control(&Control::NackTimed {
                            stream_id: e.config().stream_id,
                            packets: batch
                                .iter()
                                .map(|&seq| {
                                    (seq, wall + (e.playout_remaining_ms(seq, now) * 1e6) as u64)
                                })
                                .collect(),
                        })
                        .map_err(|e| e.to_string())?;
                    }
                }
                last_nack = now;
            }
            let available = if let Some(r) = render.as_ref() {
                ((r.frames_played().saturating_sub(rendered_device)) / width as u64).min(64)
            } else if now >= next_render {
                ((now - next_render)
                    / (width as u64 * 1_000_000_000 / format.sample_rate as u64)
                    + 1)
                .min(64)
            } else {
                0
            };
            for _ in 0..available {
                let mut b = e.render(width, now);
                if !b.priming && !b.samples.is_empty() {
                    let capture = capture_epoch.unwrap()
                        + (b.source_start as f64 / rate * 1e9).round() as u64;
                    if let Some(age) = clock.age_ns(capture, wall_ns()) {
                        let estimate = age as f64 / 1e6
                            + render
                                .as_ref()
                                .map_or(0.0, |r| r.latency_frames() as f64 / rate * 1000.0);
                        age_sum += estimate;
                        age_count += 1;
                        max_age = max_age.max(estimate);
                    }
                }
                // Verify the samples after the SPSC handoff at the last step before writing.
                let n = b.samples.len();
                if ring_write.write(&b.samples) != audio_engine::ring::WriteOutcome::Written {
                    short_writes += 1;
                }
                let mut tapped = vec![0.0; n];
                if ring_read.read(&mut tapped) * format.channels as usize != n {
                    short_writes += 1;
                }
                b.samples = tapped;
                verifier.observe_target(e.stats().target_ms);
                verifier.check(&b);
                if let Some(r) = render.as_mut() {
                    b.samples.fill(0.0);
                    if r.write(&b.samples) != n {
                        short_writes += 1;
                    }
                }
                next_render += width as u64 * 1_000_000_000 / format.sample_rate as u64;
                rendered_device += width as u64;
                if e.finished() {
                    break;
                }
            }
            if e.finished() {
                break;
            }
        }
        if engine.is_none() {
            if let Some(r) = render.as_mut() {
                let zeros = vec![0.0; r.writable()];
                r.write(&zeros);
            }
        }
        if last_audio.is_some_and(|t| now.saturating_sub(t) > 3_000_000_000) && end_total.is_none()
        {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let finished = engine.as_ref().is_some_and(|e| e.finished());
    if let Some(e) = engine.as_ref() {
        verifier.finish(e.source_position());
    }
    let mut stats = engine.map_or_else(Stats::default, |e| e.stats());
    stats.malformed_packets += peer.oversized_datagrams();
    let mut report = Report {
        mode: "receive".into(),
        profile: c.profile,
        seconds: c.seconds,
        clock_error_ppm: 0.0,
        passed: false,
        ceiling_met: true,
        realtime_thread: priority.active(),
        sender_wakeup_ms: sender_wakeup,
        rtt_percentiles_ms: clock.rtt_percentiles_ms(),
        timing_attribution: attribution(sender_wakeup, clock.rtt_percentiles_ms()),
        reasons: vec![],
        stats,
        verification: verifier.result,
        clock_offset_ns: if clock.samples > 0 {
            Some(clock.offset_ns)
        } else {
            None
        },
        clock_round_trip_ms: if clock.samples > 0 {
            Some(clock.round_trip_ns as f64 / 1e6)
        } else {
            None
        },
        estimated_latency_ms: if age_count > 0 {
            Some(age_sum / age_count as f64)
        } else {
            None
        },
        maximum_estimated_latency_ms: if age_count > 0 { Some(max_age) } else { None },
        render_underruns: render
            .as_ref()
            .map_or(0, |r| r.underruns().saturating_sub(initial_underruns)),
        injected_lost_packets: 0,
        injected_reorders: 0,
    };
    report.evaluate();
    if short_writes > 0 {
        report.passed = false;
        report.reasons.push(format!(
            "{short_writes} ring/device writes were incomplete."
        ));
    }
    if end_total != Some((c.seconds * rate).round() as u64) {
        report.passed = false;
        report
            .reasons
            .push("Sender End frame total differs from the requested --seconds duration.".into());
    }
    if !finished {
        report.passed = false;
        report.reasons.push(
            "Receiver timed out before an End marker and all source frames were consumed.".into(),
        );
    }
    Ok(report)
}

fn wakeup_percentiles(bins: &std::collections::BTreeMap<u64, u64>) -> [f64; 4] {
    let count = bins.values().sum::<u64>();
    [0.5, 0.95, 0.99, 1.0].map(|p| {
        let rank = (count as f64 * p).ceil() as u64;
        let mut n = 0;
        for (&ms, &c) in bins {
            n += c;
            if n >= rank {
                return ms as f64;
            }
        }
        0.0
    })
}
fn attribution(sender: Option<[f64; 4]>, rtt: Option<[f64; 4]>) -> String {
    match (sender,rtt) {
        (Some(s),Some(r)) if s[2]>10.0 && r[2]-r[0]<s[2]=>"Sending machine scheduling contributes to lateness; path asymmetry and receiver scheduling remain possible.".into(),
        (Some(_),Some(r)) if r[2]-r[0]>10.0=>"RTT varies: network queueing contributes to lateness; sender wake-up percentiles are reported separately.".into(),
        (Some(_),Some(_))=>"Sender wake-up and RTT show little variation; residual one-way jitter can include receiver scheduling or path asymmetry.".into(),
        _=>"Insufficient sender timing or RTT evidence to attribute lateness.".into(),
    }
}

#[cfg(test)]
mod duration_test {
    use super::*;
    #[test]
    fn short_sender_is_not_a_successful_long_receiver() {
        let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let rx_addr = rx.local_addr().unwrap();
        let tx_addr = tx.local_addr().unwrap();
        drop(rx);
        drop(tx);
        let receiver = UdpConfig {
            bind: rx_addr,
            peer: tx_addr,
            profile: Profile::Listen,
            seconds: 0.3,
            seed: 1094800177,
            loopback: true,
            signal: SignalMode::Music,
            startup_ms: None,
        };
        let sender = UdpConfig {
            bind: tx_addr,
            peer: rx_addr,
            seconds: 0.1,
            ..receiver.clone()
        };
        let receiving = std::thread::spawn(move || run_receive(receiver).unwrap());
        assert!(run_send(sender).unwrap().passed);
        let r = receiving.join().unwrap();
        assert!(!r.passed);
        assert!(r.reasons.iter().any(|s| s.contains("End frame total")));
    }
}

#[cfg(test)]
mod resend_tests {
    use super::*;
    #[test]
    fn queued_for_more_than_100_ms_is_useful_until_playout_deadline() {
        // A 150 ms queue residence used to expire this despite 450 ms left.
        let queued_at = 1_000_000_000;
        let now = queued_at + 150_000_000;
        let deadline = queued_at + 600_000_000;
        assert!(!resend_deadline_expired(now, 50_000_000, deadline));
        assert!(resend_deadline_expired(
            deadline - 27_000_000,
            50_000_000,
            deadline
        ));
    }
}

#[cfg(test)]
mod clock_age_tests {
    use super::*;
    #[test]
    fn minimum_rtt_asymmetry_can_bias_age_but_reverse_congestion_has_opposite_sign() {
        let mut clock = ClockEstimate::default();
        // Receiver PC asks sender Mac. True offset zero. The least RTT
        // exchange is 5 ms outward, 45 ms return (50 ms RTT).
        for second in 1..=32u64 {
            let t = second * 1_000_000_000;
            let outward = if second == 1 { 5_000_000 } else { 200_000_000 };
            assert!(clock.observe(t, t + outward, t + outward, t + outward + 45_000_000));
        }
        assert_eq!(clock.round_trip_ns, 50_000_000);
        assert_eq!(clock.offset_ns, -20_000_000);
        assert_eq!(
            clock.signed_age_ns(40_000_000_000, 40_015_000_000),
            Some(-5_000_000)
        );
        // Once that minimum leaves the 32-exchange window, PC->Mac
        // congestion biases the receiver's age UP, not negative.
        assert!(clock.observe(
            33_000_000_000,
            33_200_000_000,
            33_200_000_000,
            33_245_000_000
        ));
        assert_eq!(clock.offset_ns, 77_500_000);
        assert_eq!(
            clock.signed_age_ns(40_000_000_000, 40_015_000_000),
            Some(92_500_000)
        );
    }
}
