//! Silent by default. Known nonzero samples can only reach the explicitly checked BlackHole 2ch.
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    if let Err(e) = mac::run() {
        eprintln!("FAIL: {e}");
        std::process::exit(1);
    }
}
#[cfg(target_os = "macos")]
mod mac {
    use audio_types::*;
    use backend_mac::MacBackend;
    use std::{
        collections::HashMap,
        io::{BufRead, Write},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
    const PERIOD_SAMPLES: usize = 8192;
    fn signal() -> Vec<f32> {
        let mut seed = 0x12345678u32;
        (0..PERIOD_SAMPLES)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                // Exactly representable L24 steps, peak -108 dBFS (32 / 2^23).
                ((seed >> 26) as i32 - 32) as f32 / 8_388_608.0
            })
            .collect()
    }
    fn blackhole(backend: &MacBackend) -> Result<OutputInfo> {
        backend
            .list_outputs()?
            .into_iter()
            .find(|o| o.display_name == "BlackHole 2ch" && o.is_virtual)
            .ok_or_else(|| "BlackHole 2ch is required; no other output will be used.".into())
    }
    pub fn run() -> Result<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let backend = MacBackend::new();
        // The private aggregate's underlying output is the app's home in
        // CoreAudio. A route back to that same output correctly bypasses
        // the tap. Use a distinct, non-default built-in clock for the
        // source; the test destination is always virtual. No signal enters
        // this writer, and DigitalSilence zeros the final callback as well.
        if args.first().is_some_and(|a| a == "--silent-emitter") {
            let seconds = args.get(1).ok_or("Specify a duration.")?.parse::<u64>()?;
            if args.len() != 2 || !(1..=600).contains(&seconds) {
                return Err("Use --silent-emitter SECONDS (1 to 600).".into());
            }
            let sink = blackhole(&backend)?;
            if sink.id.0 != "BlackHole2ch_UID" || sink.is_default {
                return Err("Expected only a non-default BlackHole clock.".into());
            }
            backend.verify_proof_output(&sink.id, &[])?;
            let output = backend
                .list_outputs()?
                .into_iter()
                .find(|o| {
                    o.id.0 == "BuiltInSpeakerDevice" && !o.is_default && o.sample_rate == 48000
                })
                .ok_or("A separate non-default built-in clock is required.")?;
            let (mut stream, _) = backend.output_with_period(
                &output.id,
                Format {
                    sample_rate: output.sample_rate,
                    channels: 2,
                },
                Audibility::DigitalSilence,
                true,
            )?;
            let stop = Instant::now() + Duration::from_secs(seconds);
            let silence = [0.; 4096];
            while Instant::now() < stop {
                let samples = stream.writable().min(silence.len());
                if samples > 0 {
                    stream.write(&silence[..samples]);
                }
                thread::sleep(Duration::from_millis(10));
            }
            println!("Silent emitter clock frames: {}", stream.frames_played());
            return Ok(());
        }
        if args.first().is_some_and(|a| a == "--silent-clock-child") {
            if args.len() != 2 {
                return Err("Silent child requires the virtual UID.".into());
            }
            let output = blackhole(&backend)?;
            if output.id.0 != args[1] {
                return Err("Virtual output changed.".into());
            }
            let mut stream = backend.open_output(
                &output.id,
                Format {
                    sample_rate: output.sample_rate,
                    channels: 2,
                },
                Audibility::DigitalSilence,
            )?;
            stream.write(&[0.0; 4096]);
            thread::sleep(Duration::from_millis(200));
            return Ok(());
        }
        // Every signal-producing subprocess also requires the explicit grant switch.
        if args.first().is_some_and(|a| a == "--grant-and-prove")
            && args.get(1).is_some_and(|a| a == "--signal-child")
        {
            if args.len() != 3 {
                return Err("Signal child requires an exact virtual UID.".into());
            }
            return child_signal(&backend, &args[2]);
        }
        if args.first().is_some_and(|a| a == "--grant-and-prove")
            && args.get(1).is_some_and(|a| a == "--mute-child")
        {
            if args.len() != 4 {
                return Err("Mute child requires a PID and virtual UID.".into());
            }
            let pid = args[2].parse()?;
            let output = blackhole(&backend)?;
            if output.id.0 != args[3] {
                return Err("Virtual output changed.".into());
            }
            backend.verify_proof_output(&output.id, &[parent_pid()])?;
            // Register our HAL process with output-only silence, then mute only our signal child.
            let _silent = backend.open_output(
                &output.id,
                Format {
                    sample_rate: output.sample_rate,
                    channels: 2,
                },
                Audibility::DigitalSilence,
            )?;
            let _capture = backend.capture_process_for_proof_with_mute(pid, true)?;
            println!("muting");
            std::io::stdout().flush()?;
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        }
        let mode = args.first().map(String::as_str).unwrap_or("--check");
        if args.len() > 1 || !["--check", "--prove", "--grant-and-prove"].contains(&mode) {
            return Err("Usage: backend-mac-proof [--check | --prove | --grant-and-prove]".into());
        }
        if mode == "--prove" {
            return Err("Real signals are allowed only with --grant-and-prove.".into());
        }
        println!("Capture permission: {:?}", backend.capture_permission());
        println!("Core Audio apps: {}", backend.list_apps()?.len());
        let events = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed_events = events.clone();
        backend.subscribe(Box::new(move |_| {
            observed_events.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }));
        let output = blackhole(&backend)?;
        println!(
            "Virtual output: {} ({}) at {} Hz",
            output.display_name, output.id.0, output.sample_rate
        );
        backend.verify_proof_output(&output.id, &[])?;
        let format = Format {
            sample_rate: output.sample_rate,
            channels: 2,
        };
        // Keep our silent output running throughout capture, so our process has a stable HAL object.
        let mut silent = backend.open_output(&output.id, format, Audibility::DigitalSilence)?;
        silent.write(&[0.5; 4096]);
        thread::sleep(Duration::from_millis(250));
        println!(
            "DigitalSilence clock: {} frames, {} underruns",
            silent.frames_played(),
            silent.underruns()
        );
        if silent.frames_played() < output.sample_rate as u64 / 10 {
            return Err("The BlackHole device clock did not advance.".into());
        }
        // Registering our own short-lived silent child supplies a process-list event
        // without changing defaults/rates or running a main CFRunLoop.
        let child = Command::new(std::env::current_exe()?)
            .args(["--silent-clock-child", &output.id.0])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut child = ChildGuard(child);
        if !child.0.wait()?.success() {
            return Err("Silent listener witness failed.".into());
        }
        thread::sleep(Duration::from_millis(100));
        println!(
            "HAL notifications without a main run loop: {}",
            events.load(std::sync::atomic::Ordering::Relaxed)
        );
        if mode == "--check" {
            return Ok(());
        }
        if backend.capture_permission() != Permission::Granted && mode == "--grant-and-prove" {
            println!("Requesting System Audio Recording permission. Approve the macOS prompt, or allow this terminal in System Settings.");
            // Explicit proof opt-in; the product also requests only after its Allow action.
            let request = backend.request_permission_for_proof();
            if let Err(error) = request {
                eprintln!("Permission request: {error}");
            }
            let deadline = Instant::now() + Duration::from_secs(120);
            while backend.capture_permission() != Permission::Granted && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(250));
            }
        }
        if let Permission::Missing(why) = backend.capture_permission() {
            return Err(why.into());
        }
        prove(&backend, &output, format)?;
        crash_proof(&backend, &output)?;
        println!("PASS: bit-exact capture and abrupt-crash restoration on verified BlackHole 2ch.");
        Ok(())
    }
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn child_signal(backend: &MacBackend, uid: &str) -> Result<()> {
        let output = blackhole(backend)?;
        if output.id.0 != uid {
            return Err("BlackHole UID changed; refusing to play a signal.".into());
        }
        let format = Format {
            sample_rate: output.sample_rate,
            channels: 2,
        };
        backend.verify_proof_output(&output.id, &[parent_pid()])?;
        // Audible is limited to this checked virtual endpoint; never a default or physical device.
        let mut stream = backend.open_output(&output.id, format, Audibility::Audible)?;
        println!("ready");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if line.trim() != "start" {
            return Err("No start command received.".into());
        }
        let pattern = signal();
        let mut offset = 0;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            // Recheck consumers while signalling; stop immediately if another reader opens.
            backend.verify_proof_readers(&output.id, &[parent_pid()])?;
            let n = stream.write(&pattern[offset..]);
            offset = (offset + n) % pattern.len();
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
    fn parent_pid() -> u32 {
        unsafe extern "C" {
            fn getppid() -> i32;
        }
        unsafe { getppid() as u32 }
    }
    fn ready(child: &mut ChildGuard, expected: &'static str) -> Result<()> {
        let stdout = child.0.stdout.take().ok_or("Child stdout closed")?;
        let (send, receive) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let r = std::io::BufReader::new(stdout).read_line(&mut line);
            let _ = send.send((r, line));
        });
        let (result, line) = receive.recv_timeout(Duration::from_secs(5))?;
        result?;
        if line.trim() != expected {
            return Err(format!("Proof child did not report {expected}.").into());
        }
        Ok(())
    }
    fn energy(
        monitor: &mut dyn CaptureStream,
        duration: Duration,
        backend: &MacBackend,
        output: &OutputInfo,
        allowed: &[u32],
    ) -> Result<usize> {
        let deadline = Instant::now() + duration;
        let mut data = [0.0; 8192];
        let mut nonzero = 0;
        let mut frames = 0;
        while Instant::now() < deadline {
            backend.verify_proof_writers(&output.id, allowed)?;
            let n = monitor.read(&mut data);
            frames += n;
            nonzero += data[..n].iter().filter(|s| **s != 0.0).count();
            thread::sleep(Duration::from_millis(1));
        }
        if frames == 0 {
            return Err("BlackHole input witness received no frames.".into());
        }
        if monitor.stats().glitches != 0 || monitor.stats().overrun_frames != 0 {
            return Err("BlackHole input witness lost frames.".into());
        }
        Ok(nonzero)
    }
    fn crash_proof(backend: &MacBackend, output: &OutputInfo) -> Result<()> {
        backend.verify_proof_output(&output.id, &[])?;
        // Reading BlackHole's input requires pre-existing microphone permission. This
        // method checks it without prompting and fails before IO if it is missing.
        backend.verify_proof_writers(&output.id, &[std::process::id()])?;
        let mut monitor = backend.monitor_virtual_for_proof(&output.id)?;
        let child = Command::new(std::env::current_exe()?)
            .args(["--grant-and-prove", "--signal-child", &output.id.0])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut emitter = ChildGuard(child);
        ready(&mut emitter, "ready")?;
        writeln!(
            emitter.0.stdin.as_mut().ok_or("Emitter stdin closed")?,
            "start"
        )?;
        // Flush startup then demonstrate a live physical-loopback witness.
        let _ = energy(
            &mut *monitor,
            Duration::from_millis(400),
            backend,
            output,
            &[std::process::id(), emitter.0.id()],
        )?;
        if energy(
            &mut *monitor,
            Duration::from_millis(300),
            backend,
            output,
            &[std::process::id(), emitter.0.id()],
        )? == 0
        {
            return Err("Crash witness cannot hear the verified virtual signal.".into());
        }
        let child = Command::new(std::env::current_exe()?)
            .args([
                "--grant-and-prove",
                "--mute-child",
                &emitter.0.id().to_string(),
                &output.id.0,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut muter = ChildGuard(child);
        ready(&mut muter, "muting")?;
        let _ = energy(
            &mut *monitor,
            Duration::from_millis(400),
            backend,
            output,
            &[std::process::id(), emitter.0.id(), muter.0.id()],
        )?;
        if energy(
            &mut *monitor,
            Duration::from_millis(300),
            backend,
            output,
            &[std::process::id(), emitter.0.id(), muter.0.id()],
        )? != 0
        {
            return Err("Crash proof failed: source was not muted on BlackHole.".into());
        }
        // Kill exactly our muter, without Drop/normal tap teardown in that process.
        muter.0.kill()?;
        muter.0.wait()?;
        let _ = energy(
            &mut *monitor,
            Duration::from_millis(400),
            backend,
            output,
            &[std::process::id(), emitter.0.id(), muter.0.id()],
        )?;
        if energy(
            &mut *monitor,
            Duration::from_millis(500),
            backend,
            output,
            &[std::process::id(), emitter.0.id(), muter.0.id()],
        )? == 0
        {
            return Err("Crash proof failed: direct virtual playback did not resume.".into());
        }
        backend.verify_proof_output(&output.id, &[std::process::id()])?;
        println!("Crash restoration passed (virtual input witness: playing, muted, playing).");
        Ok(())
    }
    fn prove(backend: &MacBackend, output: &OutputInfo, format: Format) -> Result<()> {
        let child = Command::new(std::env::current_exe()?)
            .arg("--grant-and-prove")
            .arg("--signal-child")
            .arg(&output.id.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut child = ChildGuard(child);
        ready(&mut child, "ready")?;
        let pid = child.0.id();
        // The child opens BlackHole with no permission-sensitive API. Find its process object.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if backend.list_apps()?.iter().any(|a| a.pids.contains(&pid)) {
                break;
            }
            if Instant::now() >= deadline {
                return Err(
                    "Could not identify the isolated signal child in the Core Audio process list."
                        .into(),
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
        let mut capture = backend.capture_process_for_proof(pid)?;
        if capture.format() != format {
            return Err(format!(
                "Tap format {:?} differs from BlackHole {:?}; no resampling allowed.",
                capture.format(),
                format
            )
            .into());
        }
        writeln!(child.0.stdin.as_mut().ok_or("Child stdin closed")?, "start")?;
        let pattern = signal();
        let mut positions = HashMap::new();
        for (index, value) in pattern.iter().enumerate() {
            positions
                .entry(value.to_bits())
                .or_insert_with(Vec::new)
                .push(index);
        }
        let mut candidates: Vec<(usize, usize)> = Vec::new();
        let mut best = 0;
        let mut observed = 0;
        let mut nonzero = 0;
        let mut samples = vec![0.0; 16384];
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let n = capture.read(&mut samples);
            observed += n;
            for sample in &samples[..n] {
                if *sample != 0.0 {
                    nonzero += 1;
                }
                candidates.retain_mut(|(next, run)| {
                    if sample.to_bits() != pattern[*next].to_bits() {
                        return false;
                    }
                    *next = (*next + 1) % pattern.len();
                    *run += 1;
                    best = best.max(*run);
                    true
                });
                if candidates.is_empty() {
                    if let Some(indices) = positions.get(&sample.to_bits()) {
                        candidates.extend(indices.iter().map(|i| ((i + 1) % pattern.len(), 1)));
                    }
                }
            }
            if best >= format.sample_rate as usize * format.channels as usize {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let stats = capture.stats();
        println!("Capture child {pid}: {observed} samples, {nonzero} nonzero; longest bit-exact run {best} samples; stats {stats:?}");
        if best < format.sample_rate as usize * format.channels as usize {
            return Err(
                "Capture did not preserve a full second of the known signal bit-exactly.".into(),
            );
        }
        if stats.overrun_frames != 0 || stats.glitches != 0 {
            return Err("Capture reported lost frames or an unsupported buffer layout.".into());
        }
        println!("Bit-exact capture passed (one continuous second).");
        Ok(())
    }
}
