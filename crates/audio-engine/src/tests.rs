use super::*;
#[test]
fn local_raw_frames_keep_hybrid_drift_with_small_device_buffer() {
    for (profile, render_ms, target_ms) in [
        (Profile::Listen, 2, 4.),
        (Profile::Watch, 2, 4.),
        (Profile::Listen, 10, 12.),
    ] {
        for ppm in [-200., 200.] {
            let mut config = Config::local(profile, 1, Format::DEFAULT);
            config.initial_target_ms = Some(target_ms);
            let mut engine = Engine::new(config).unwrap();
            let samples = [0.; 192]; // 96 frames, deliberately half a storage block.
            let mut capture = 0u64;
            let mut render = 0u64;
            let end = 180_000_000_000u64;
            let (mut next_capture, mut next_render) = (0, 0);
            while next_capture.min(next_render) < end {
                if next_capture <= next_render {
                    engine.receive_local(&samples, next_capture).unwrap();
                    capture += 1;
                    next_capture = (capture as f64 * 2_000_000. / (1. + ppm / 1e6)) as u64;
                } else {
                    engine.render(48 * render_ms as usize, next_render);
                    render += 1;
                    next_render = render * render_ms * 1_000_000;
                }
            }
            let stats = engine.stats();
            assert!(
                stats.target_ms <= target_ms + render_ms as f64,
                "{ppm}: {stats:?}"
            );
            assert_eq!(stats.concealed_frames, 0, "{ppm}: {stats:?}");
            assert!(stats.digital_corrections > 0, "{ppm}: {stats:?}");
            assert_eq!(stats.quiet_corrections + stats.forced_corrections, 0);
            let net = stats.removed_frames as i64 - stats.inserted_frames as i64;
            assert!(
                net as f64 * ppm > 0.,
                "wrong correction direction: {ppm}: {net}"
            );
            println!("local {profile:?} render={render_ms}ms ppm={ppm} target={}ms concealed={} digital={} forced={} net_frames={net}", stats.target_ms, stats.concealed_frames, stats.digital_corrections, stats.forced_corrections);
        }
    }
}
fn packet(seq: u64, value: f32) -> Packet {
    Packet {
        stream_id: 1,
        sequence: seq,
        sample_position: seq * 192,
        format: Format::DEFAULT,
        capture_ns: 0,
        retransmitted: false,
        samples: vec![value; 384],
    }
}
#[test]
fn live_delay_tracks_rendered_position_even_after_a_late_offer() {
    let mut e = Engine::new(Config::new(Profile::Live, 1, Format::DEFAULT)).unwrap();
    for seq in 0..20 {
        e.receive(packet(seq, 0.4), 1_000_000_000 + seq * 4_000_000, 0.5);
    }
    assert!(e.stats_ref().held_ms.is_none());
    let first = e.render(48, 1_080_000_000);
    assert_eq!(first.source_start, 0);
    assert!(first.concealed.is_empty());
    assert!((e.stats_ref().held_ms.unwrap() - 80.).abs() < 0.01);
    assert!(e.stats_ref().target_ms < 20.);
    e.render(48, 1_081_000_000);
    assert!((e.stats_ref().held_ms.unwrap() - 80.).abs() < 0.01);
    e.restart_stream(2);
    assert!(e.stats_ref().held_ms.is_none());
}
#[test]
fn live_join_waits_for_reordering_but_never_plays_a_missing_prefix() {
    for first in [0, 1, 165] {
        let mut config = Config::new(Profile::Live, 1, Format::DEFAULT);
        config.live_join = true;
        let mut engine = Engine::new(config).unwrap();
        for (i, seq) in [first + 1, first, first + 2, first + 3, first + 4]
            .into_iter()
            .enumerate()
        {
            engine.receive(packet(seq, 0.4), 1_000_000_000 + i as u64 * 4_000_000, 0.);
        }
        let start = engine.render(96, 1_016_000_000);
        assert!(!start.priming);
        assert_eq!(start.source_start, first * 192);
        assert!(start.concealed.is_empty());
        assert_eq!(engine.stats_ref().startup_unavailable_frames, first * 192);
        assert!(engine.stats_ref().held_ms.unwrap() < 24.);
        if first > 0 {
            engine.receive(packet(first - 1, 0.4), 1_017_000_000, 0.);
            assert_eq!(engine.stats_ref().late_packets, 1);
        }
        assert!(engine.render(96, 1_018_000_000).source_start > start.source_start);
    }
}
#[test]
fn live_cable_drains_a_late_offer_without_a_splice() {
    fn run(enabled: bool) -> (f64, f64) {
        let mut config = Config::new(Profile::Live, 1, Format::DEFAULT);
        config.initial_target_ms = Some(16.);
        config.live_catchup = enabled;
        let mut engine = Engine::new(config).unwrap();
        let mut first = 0.;
        let mut cursor = 0.;
        // At the first callback the offer arrived with 52 ms of buffered audio.
        for seq in 0..=10_013 {
            let now = 1_000_000_000 + seq * 4_000_000;
            engine.receive(packet(seq, 0.4), now, 0.5);
            if seq < 13 {
                continue;
            }
            let block = engine.render(192, now);
            assert!(!block.priming && block.correction.is_none() && block.concealed.is_empty());
            assert!((0.999..=1.001).contains(&block.source_step));
            let start = block.source_start as f64 + block.source_fraction;
            assert!((start - cursor).abs() < 0.001);
            cursor = start + 192. * block.source_step;
            if seq == 13 {
                first = engine.stats_ref().held_ms.unwrap();
            }
        }
        let stats = engine.stats_ref();
        assert_eq!(stats.concealed_frames, 0);
        (first, stats.held_ms.unwrap())
    }
    let before = run(false);
    let after = run(true);
    println!("Live late offer, held ms at 0 and 40 s: baseline {before:?}, catchup {after:?}");
    assert!((before.0 - 52.).abs() < 0.01 && before.0 == after.0);
    assert!(after.1 >= 16. && after.1 <= 24. && before.1 - after.1 > 14.);
}
#[test]
fn jitter_does_not_become_drift_and_duplicates_do_not_size_target() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    for seq in 0..5000 {
        let delay = if seq % 500 > 400 {
            300_000_000
        } else {
            8_000_000
        };
        e.receive(
            packet(seq, 0.4),
            seq * 4_000_000 + delay,
            delay as f64 / 1e6,
        );
    }
    let before = e.lateness.count;
    e.receive(packet(100, 0.4), 30_000_000_000, 999.0);
    assert_eq!(before, e.lateness.count);
    assert_eq!(e.stats.duplicate_packets, 1);
    assert!(e.clock.slope < 1.00005 && e.clock.slope > 0.99995);
}
#[test]
fn correction_crossfade_spans_callbacks_and_has_cooldown() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    for seq in 0..200 {
        let mut p = packet(seq, 0.0);
        for i in 0..192 {
            p.samples[2 * i] =
                (std::f32::consts::TAU * 440.0 * (seq * 192 + i as u64) as f32 / 48000.0).sin()
                    * 0.4;
            p.samples[2 * i + 1] = p.samples[2 * i];
        }
        e.receive(p, seq * 4_000_000, 0.0);
    }
    e.started = true;
    let mut corrections = 0;
    let mut fades = 0;
    for i in 0..50 {
        let b = e.render(192, 500_000_000 + i * 4_000_000);
        corrections += usize::from(b.correction.is_some());
        fades += usize::from(b.crossfade.is_some());
    }
    assert_eq!(corrections, 1);
    assert!(fades >= 3);
}
#[test]
fn midstream_join_and_stalled_renderer_reprime_and_count() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.receive(packet(10000, 0.4), 0, 0.0);
    assert_eq!(e.source_position(), 1920000);
    assert_eq!(e.stats.reprimes, 1);
    e.receive(packet(20000, 0.4), 3_000_000_000, 0.0);
    assert_eq!(e.source_position(), 3840000);
    assert_eq!(e.stats.reprimes, 2);
}
#[test]
fn nacks_wait_for_rtt() {
    let mut config = Config::new(Profile::Watch, 1, Format::DEFAULT);
    config.initial_target_ms = Some(80.);
    let mut e = Engine::new(config).unwrap();
    e.receive(packet(1, 0.4), 0, 0.0);
    assert_eq!(e.nacks(0, 30.0), vec![0]);
    assert!(e.nacks(12_000_000, 30.0).is_empty());
    assert_eq!(e.nacks(46_000_000, 30.0), vec![0]);
}

#[test]
fn nacks_keep_retrying_until_the_round_trip_deadline() {
    let mut config = Config::new(Profile::Listen, 1, Format::DEFAULT);
    config.initial_target_ms = Some(700.0);
    let mut e = Engine::new(config).unwrap();
    e.receive(packet(1, 0.4), 0, 0.0);
    // A 26 ms RTT allows another try every 39 ms, well beyond three tries.
    for ms in (0..=663).step_by(39) {
        assert_eq!(e.nacks(ms * 1_000_000, 26.0), vec![0], "at {ms} ms");
        assert!(e.nacks(ms * 1_000_000 + 1, 26.0).is_empty());
    }
    assert!(e.nacks(673_000_000, 26.0).is_empty());
    assert!(e.nacks(702_000_000, 26.0).is_empty());
    assert_eq!(e.stats.nack_requests, 18);
    // The deadline also suppresses a first request, independently of pacing.
    let mut fresh = Engine::new(e.config.clone()).unwrap();
    fresh.receive(packet(1, 0.4), 0, 0.0);
    assert!(fresh.nacks(673_000_000, 26.0).is_empty());
}

#[test]
fn listen_ceiling_uses_requirement_instead_of_held_safe_start() {
    let mut config = Config::new(Profile::Listen, 1, Format::DEFAULT);
    config.initial_target_ms = Some(700.0);
    let mut e = Engine::new(config).unwrap();
    e.stats.required_ms = 310.0;
    e.ceiling();
    assert!(!e.stats.ceiling_exceeded);
    assert!(e.stats.ceiling_reason.is_none());
    e.stats.required_ms = 510.0;
    e.ceiling();
    assert!(e.stats.ceiling_exceeded);
    assert!(e.stats.ceiling_reason.as_ref().unwrap().contains("510 ms"));
    assert!(!e
        .stats
        .ceiling_reason
        .as_ref()
        .unwrap()
        .contains("needs 700"));
    assert_eq!(e.stats.target_ms, 700.0);
}

#[test]
fn negative_age_packets_are_played_bit_exactly() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    let p = packet(0, 0.4);
    let expected = p.samples.clone();
    e.receive(p, 0, -4.0);
    let block = e.render(192, 700_000_000);
    assert!(!block.priming);
    assert_eq!(block.samples, expected);
    assert!(block.concealed.is_empty());
    assert_eq!(e.stats.negative_age_packets, 1);
    assert_eq!(e.stats.received_packets, 1);
    assert_eq!(e.stats.malformed_packets, 0);
    assert_eq!(e.stats.max_lateness_ms, 0.0);
}

#[test]
fn concealment_raises_a_gap_floor_and_names_its_cause() {
    let mut config = Config::new(Profile::Listen, 1, Format::DEFAULT);
    config.initial_target_ms = Some(700.0);
    let mut e = Engine::new(config).unwrap();
    e.receive(packet(1, 0.4), 0, 0.0);
    let block = e.render(192, 700_000_000);
    assert_eq!(block.concealed, vec![(0, 192)]);
    assert_eq!(e.stats.required_ms, 804.0);
    assert!(e.stats.ceiling_exceeded);
    assert_eq!(e.stats.target_ms, 804.0);
    let reason = e.stats.ceiling_reason.as_ref().unwrap();
    assert!(reason.contains("gap") && reason.contains("not yet") && reason.contains("500 ms"));
    assert!(!reason.contains("Measured packet lateness"));
}

#[test]
fn sender_restart_clears_old_epoch_and_recovery_is_counted() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.receive(packet(0, 0.4), 0, 0.0);
    e.cursor = 96000.0;
    e.restart_stream(2);
    let mut p = packet(0, 0.2);
    p.stream_id = 2;
    e.receive(p, 1_000_000, 0.0);
    assert_eq!(e.stats.reprimes, 1);
    assert_eq!(e.stats.resync_discarded_frames, 96000);
    let b = e.render(192, 701_000_000);
    assert!(!b.priming);
    assert_eq!(b.samples[0], 0.2);
}

#[test]
fn ten_ms_insertion_can_span_a_four_ms_callback() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    for seq in 0..500 {
        e.receive(packet(seq, 0.4), seq * 4_000_000, 0.0);
    }
    e.cursor = 48000.0;
    e.started = true;
    let mut found = false;
    for i in 0..30 {
        let before = e.cursor;
        let b = e.render(192, 1_320_000_000 + i * 4_000_000);
        if let Some(c) = b.correction {
            assert_eq!(c.delta_frames, -480);
            assert_eq!(e.cursor, before - 288.0);
            found = true;
        }
    }
    assert!(found);
    assert_eq!(e.stats.inserted_frames, 480);
}

#[test]
fn paused_renderer_with_continuing_packets_rejoins_live_timeline() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.started = true;
    e.last_render_ns = Some(0);
    e.last_packet_ns = Some(2_999_000_000);
    e.receive(packet(750, 0.4), 3_000_000_000, 0.0);
    assert_eq!(e.stats.reprimes, 1);
    assert_eq!(e.source_position(), 144000);
    assert!(!e.render(192, 3_700_000_000).priming);
}
#[test]
fn forced_insertion_has_lookahead_below_old_hard_plus_seven_ms() {
    for (profile, target, now) in [
        (Profile::Listen, 500.0, 933_000_000),
        (Profile::Watch, 22.0, 507_000_000),
    ] {
        let mut config = Config::new(profile, 1, Format::DEFAULT);
        config.initial_target_ms = Some(target);
        let mut e = Engine::new(config).unwrap();
        for seq in 0..129 {
            e.receive(packet(seq, 0.4), seq * 4_000_000, 0.0);
        }
        e.cursor = 24000.0;
        e.started = true;
        let b = e.render(192, now);
        assert!(b.correction.is_some(), "{profile:?}");
        let c = b.correction.unwrap();
        assert!(c.delta_frames < 0);
        if profile == Profile::Listen {
            assert!(c.dropout_avoidance);
            assert!(c.depth_error_ms.abs() < 200.0);
            assert!(
                !e.forced_active,
                "an emergency must not latch loud corrections"
            );
        }
        assert!(b.concealed.is_empty());
    }
}

#[test]
fn listen_hard_limit_is_200_ms_in_both_directions() {
    for error in [
        -201.0_f64,
        -199.0,
        199.0,
        201.0,
        127.5323,
        58.29363377330204,
    ] {
        let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
        for seq in 0..500 {
            e.receive(packet(seq, 0.4), seq * 4_000_000, 0.0);
        }
        e.cursor = 48000.0;
        e.started = true;
        for i in 0..20 {
            e.render(192, ((1700.0 + error) * 1e6) as u64 + i * 4_000_000);
        }
        assert_eq!(e.stats.forced_corrections, u64::from(error.abs() > 200.0));
        assert_eq!(e.stats.concealed_packets, 0);
    }
    assert_eq!(DriftConfig::default().limits(Profile::Watch), (5.0, 15.0));
}

#[test]
fn listen_adopts_startup_depth_once_without_claiming_it_is_required() {
    for (extra, expected) in [(127.5323, 827.5323), (130.0, 830.0), (1000.0, 1500.0)] {
        let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
        let mut arrivals: Vec<_> = (0..400)
            .map(|seq| {
                // The first 200 ms of capture arrive late; later packets establish
                // the real clock envelope before priming ends.
                let delay = if seq < 50 { extra } else { 0.0 };
                (seq * 4_000_000 + (delay * 1e6) as u64, seq, delay)
            })
            .collect();
        arrivals.sort_by_key(|&(now, seq, _)| (now, seq));
        for (now, seq, delay) in arrivals {
            e.receive(packet(seq, 0.4), now, delay);
        }
        e.render(192, ((700.0 + extra) * 1e6) as u64);
        assert!((e.stats.target_ms - expected).abs() < 1e-6);
        assert_eq!(e.stats.required_ms > 500.0, extra > 500.0);
        assert_eq!(e.stats.ceiling_exceeded, extra > 500.0);
        let held = e.stats.target_ms;
        e.render(192, ((710.0 + extra) * 1e6) as u64);
        assert_eq!(e.stats.target_ms, held);
    }
}

#[test]
fn stale_duplicate_does_not_enter_jitter_twice() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.started = true;
    e.cursor = 384.0;
    e.receive(packet(0, 0.4), 100_000_000, 100.0);
    e.receive(packet(0, 0.4), 200_000_000, 200.0);
    assert_eq!(e.lateness.count, 1);
    assert_eq!(e.stats.late_packets, 1);
    assert_eq!(e.stats.duplicate_packets, 1);
}
#[test]
fn pending_emergency_is_revalidated_when_packets_fill_the_buffer() {
    let mut e = Engine::new(Config::new(Profile::Watch, 1, Format::DEFAULT)).unwrap();
    for seq in 0..200 {
        e.receive(packet(seq, 0.4), seq * 4_000_000, 0.0);
    }
    e.started = true;
    e.cursor = 4800.0;
    e.last_correction = Some(100_000_000);
    e.planned = Some((4800, 144, CorrectionKind::Forced));
    let b = e.render(192, 200_000_000);
    assert!(b.correction.is_none());
    assert!(e.planned.is_none());
}

#[test]
fn sustained_tone_splice_aligns_waveform_phase() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    for seq in 0..200 {
        let mut p = packet(seq, 0.0);
        for i in 0..192 {
            let value = (std::f64::consts::TAU * 440.0 * (seq * 192 + i as u64) as f64 / 48000.0)
                .sin() as f32
                * 0.4;
            p.samples[2 * i] = value;
            p.samples[2 * i + 1] = value;
        }
        e.receive(p, seq * 4_000_000, 0.0);
    }
    e.started = true;
    let mut found = false;
    for i in 0..20 {
        if let Some(c) = e.render(192, 500_000_000 + i * 4_000_000).correction {
            let phase = (c.delta_frames.unsigned_abs() as f64 * 440.0 / 48000.0).fract();
            assert!(
                phase.min(1.0 - phase) < 0.05,
                "unaligned lag {}",
                c.delta_frames
            );
            found = true;
        }
    }
    assert!(found);
}

#[test]
fn contiguous_gap_grows_once_then_uses_actual_late_arrival_and_keeps_floor() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.receive(packet(2, 0.4), 0, 0.0);
    assert_eq!(e.nacks(0, 45.0), vec![0, 1]);
    e.render(192, 700_000_000);
    e.render(192, 704_000_000);
    assert_eq!(e.stats.target_ms, 808.0);
    assert_eq!(e.stats.concealment_events, 1);
    assert_eq!(e.stats.incidents[0].frames, 384);
    assert_eq!(e.stats.incidents[0].nack_attempts, 2);
    assert_eq!(e.stats.incidents[0].rtt_ms, 45.0);
    e.receive(packet(0, 0.4), 950_000_000, 950.0);
    assert_eq!(e.stats.target_ms, 1008.0); // 708 held + (250 late + 50)
    assert_eq!(e.stats.incidents[0].arrival_lateness_ms, Some(250.0));
    e.adapt(2_000_000_000);
    assert_eq!(e.stats.required_ms, 1008.0);
    assert!(e
        .stats
        .ceiling_reason
        .as_ref()
        .unwrap()
        .contains("250 ms after playout"));
    e.adapt(600_949_000_000);
    assert_eq!(e.stats.required_ms, 1008.0);
    e.adapt(601_950_000_000);
    assert_eq!(e.stats.concealment_floor_ms, 0.0);
    assert!(e.stats.required_ms < 500.0);
}

#[test]
fn incident_log_keeps_first_and_last_and_caps_listen_growth() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    for i in 0..80 {
        e.stats.rendered_frames = i * 384;
        e.record_gap(i * 384, 192, i * 384, i * 8_000_000);
    }
    assert_eq!(e.stats.incidents.len(), 64);
    assert_eq!(e.stats.incidents.capacity(), 64);
    assert_eq!(e.stats.incidents[0].id, 1);
    assert_eq!(e.stats.incidents[1].id, 18);
    assert_eq!(e.stats.incidents[63].id, 80);
    assert_eq!(e.stats.target_ms, 1500.0);
}

#[test]
fn listen_start_and_shrink_floor_are_500_on_every_drift_path() {
    for mode in [
        DriftMode::Hybrid,
        DriftMode::Disabled,
        DriftMode::ContinuousResampling,
    ] {
        let mut config = Config::new(Profile::Listen, 1, Format::DEFAULT);
        config.initial_target_ms = Some(8.0);
        config.drift_mode = mode;
        let mut e = Engine::new(config).unwrap();
        assert_eq!(e.stats.target_ms, 500.0);
        e.stats.target_ms = 500.5;
        e.started = true; // Exercise shrinking, independently of startup adoption.
        for seq in 0..300 {
            e.receive(packet(seq, 0.0), seq * 4_000_000, 0.0);
        }
        e.render(192, 31_000_000_000);
        assert_eq!(e.stats.target_ms, 500.0);
    }
}

#[test]
fn rolling_ten_minute_window_expires_points_individually_without_resetting_clock() {
    let mut lateness = Lateness::new();
    let mut clock = SourceClock::default();
    for ms in (0..=602_000u64).step_by(4) {
        let now = ms * 1_000_000;
        lateness.add(now, 15.0);
        clock.observe(ms as f64 / 1000.0, ms as f64 / 1000.0 + 0.008);
        if ms >= 599_900 {
            assert_eq!(lateness.percentile(0.999), 15.0);
            assert_eq!(lateness.count, 150_001.min(ms / 4 + 1));
            assert!((clock.slope - 1.0).abs() < 1e-10);
            assert!((clock.intercept - 0.008).abs() < 1e-9);
        }
    }
}

#[test]
fn a_late_first_gap_preserves_a_second_gaps_increment() {
    let mut e = Engine::new(Config::new(Profile::Listen, 1, Format::DEFAULT)).unwrap();
    e.record_gap(0, 192, 0, 700_000_000);
    e.stats.rendered_frames = 384;
    e.record_gap(384, 192, 384, 708_000_000);
    assert_eq!(e.stats.target_ms, 900.0);
    e.receive(packet(0, 0.4), 950_000_000, 950.0);
    // First event learns 300 instead of 100, preserving the second's 100.
    assert_eq!(e.stats.target_ms, 1100.0);
    assert_eq!(e.stats.concealment_floor_ms, 1100.0);
    assert_eq!(e.stats.incidents[0].growth_ms, 300.0);
    assert_eq!(e.stats.concealment_events, 2);
}

#[test]
fn live_repeated_wifi_holes_refill_once_without_burdening_a_healthy_path() {
    fn run(repeat: bool, protect: bool) -> (Stats, u64) {
        let mut cfg = Config::new(Profile::Live, 1, Format::DEFAULT);
        cfg.live_join = true;
        cfg.live_protection = protect;
        cfg.live_catchup = true;
        let mut player = Engine::new(cfg).unwrap();
        let mut next = 0;
        let mut early = 0;
        for ms in 0..12000u64 {
            let now = 1_000_000_000 + ms * 1_000_000;
            let burst = ms >= 524 && (repeat || ms < 1048) && ms % 524 < 90;
            if !burst {
                while next * 4 <= ms {
                    player.receive(packet(next, 0.4), now, 0.);
                    next += 1;
                }
            }
            let b = player.render(48, now);
            assert_eq!(b.samples.len(), 96);
            if ms == 2400 {
                early = player.stats_ref().concealed_frames;
                assert!(player.stats_ref().gap_recent);
            }
        }
        (player.stats(), early)
    }
    let (raw, _) = run(true, false);
    let (guarded, early) = run(true, true);
    let (once, _) = run(false, true);
    println!("Repeated 90/524ms stalls: unguarded {} frames, protected {} ({} refill), after warmup {}, held {:?}; isolated {:?}",
        raw.concealed_frames,guarded.concealed_frames,guarded.refill_frames,guarded.concealed_frames-early,guarded.held_ms,once.held_ms);
    assert!(guarded.concealed_frames >= guarded.refill_frames && guarded.refill_frames > 0);
    assert!(guarded.concealed_frames < raw.concealed_frames / 4);
    assert_eq!(guarded.concealed_frames, early);
    assert!(!guarded.gap_recent && !once.gap_recent && raw.gap_recent);
    assert!(guarded.ceiling_exceeded);
    assert!((90.0..=110.).contains(&guarded.held_ms.unwrap()));
    assert_eq!(once.refill_frames, 0);
    assert_eq!(once.burst_floor_ms, 0.);
    assert!(once.held_ms.unwrap() < 16.);
}
