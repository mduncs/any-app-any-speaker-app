//! Read-only device/app listing. The ordered W1 proof is windows-route-probe.
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    use audio_types::Backend;
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        if std::env::args().any(|a| a == "--self-test") {
            return Err("Use: cargo run -p backend-windows --features test-support --bin windows-route-probe (ordered zero-buffer routing and crash proof)".into());
        }
        // A listing must not restore or otherwise change any application's settings.
        let backend = backend_windows::WindowsBackend::test_without_recovery()?;
        if std::env::args().any(|a| a == "--latency-test") {
            use audio_types::{Audibility, RenderStream};
            let output = backend
                .list_outputs()?
                .into_iter()
                .find(|o| {
                    o.display_name
                        .to_lowercase()
                        .contains("steam streaming speakers")
                })
                .ok_or("Steam Streaming Speakers is required")?;
            let format = audio_types::Format {
                sample_rate: output.sample_rate,
                channels: output.channels,
            };
            println!(
                "LOOPBACK buffer_period_latency_frames={:?}",
                backend.test_loopback_timing(&output.id)?
            );
            for low in [false, true] {
                let mut stream = if low {
                    backend.low_latency_output_stream(
                        &output.id,
                        format,
                        Audibility::DigitalSilence,
                    )?
                } else {
                    backend.output_stream(&output.id, format, Audibility::DigitalSilence)?
                };
                let start = std::time::Instant::now();
                let mut baseline = None;
                while start.elapsed().as_secs() < 12 {
                    let samples = stream
                        .writable()
                        .min(format.sample_rate as usize / 100 * format.channels as usize);
                    stream.write(&vec![0.; samples]);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    if start.elapsed().as_secs() >= 2 && baseline.is_none() {
                        baseline =
                            Some((std::time::Instant::now(), cpu_seconds(), stream.underruns()));
                    }
                }
                let (began, cpu, underruns) = baseline.unwrap();
                println!("LATENCY low={low} rate={} device_ms={} frames={} startup_underruns={} steady_underruns={} cpu_one_core_pct={:.4} {:?}", format.sample_rate,
                    stream.latency_frames() as f64 * 1000. / format.sample_rate as f64,
                    stream.frames_played(), underruns, stream.underruns().saturating_sub(underruns),
                    100. * (cpu_seconds() - cpu) / began.elapsed().as_secs_f64(), stream.diagnostics());
            }
            return Ok(());
        }
        if std::env::args().any(|a| a == "--session-helper") {
            use audio_types::{Audibility, Format};
            let output = backend
                .list_outputs()?
                .into_iter()
                .find(|o| {
                    o.display_name
                        .to_lowercase()
                        .contains("steam streaming speakers")
                })
                .ok_or("Steam Streaming Speakers is required for the silent session test")?;
            let _stream =
                backend.output_stream(&output.id, Format::DEFAULT, Audibility::DigitalSilence)?;
            let mut input = String::new();
            std::io::stdin().read_line(&mut input)?;
            return Ok(());
        }
        if std::env::args().any(|a| a == "--watch-test") {
            return watch_test(&backend);
        }
        for output in backend.list_outputs()? {
            println!("OUTPUT {output:?}");
        }
        for app in backend.list_apps()? {
            println!("APP {app:?}");
        }
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("FAIL: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn cpu_seconds() -> f64 {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let (mut created, mut ended, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut ended,
            &mut kernel,
            &mut user,
        )
        .unwrap();
    }
    let ticks = |time: FILETIME| ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
    (ticks(kernel) + ticks(user)) as f64 / 10_000_000.
}

#[cfg(windows)]
fn watch_test(backend: &backend_windows::WindowsBackend) -> Result<(), Box<dyn std::error::Error>> {
    use audio_types::{Backend, BackendEvent};
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };
    struct Helper(Child);
    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let (send, events) = mpsc::channel();
    backend.subscribe(Box::new(move |event| {
        let _ = send.send(event);
    }));
    backend.test_endpoint_notifications()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let (mut outputs, mut default) = (0, false);
    while Instant::now() < deadline && (outputs < 3 || !default) {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(BackendEvent::OutputsChanged) => outputs += 1,
            Ok(BackendEvent::DefaultOutputChanged) => default = true,
            _ => (),
        }
    }
    if outputs < 3 || !default {
        return Err("Injected endpoint callbacks did not reach subscribers".into());
    }
    println!("ENDPOINTS added/removed/state/default callbacks reached subscribers (injected)");
    let before = Instant::now();
    let mut helper = Helper(
        Command::new(std::env::current_exe()?)
            .arg("--session-helper")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let pid = helper.0.id();
    let mut saw_event = false;
    while before.elapsed() < Duration::from_secs(10) {
        saw_event |= events
            .try_iter()
            .any(|e| matches!(e, BackendEvent::AppsChanged));
        if saw_event && backend.list_apps()?.iter().any(|a| a.pids.contains(&pid)) {
            break;
        }
        if helper.0.try_wait()?.is_some() {
            return Err("Silent session helper exited early".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !saw_event || !backend.list_apps()?.iter().any(|a| a.pids.contains(&pid)) {
        return Err("Session appearance did not reach inventory and subscribers".into());
    }
    println!(
        "APPEARED pid={pid} elapsed_ms={}",
        before.elapsed().as_millis()
    );
    for _ in events.try_iter() {}
    helper.0.kill()?;
    helper.0.wait()?;
    let before = Instant::now();
    saw_event = false;
    while before.elapsed() < Duration::from_secs(10) {
        saw_event |= events
            .try_iter()
            .any(|e| matches!(e, BackendEvent::AppsChanged));
        if saw_event && !backend.list_apps()?.iter().any(|a| a.pids.contains(&pid)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !saw_event || backend.list_apps()?.iter().any(|a| a.pids.contains(&pid)) {
        return Err("Session disappearance did not reach inventory and subscribers".into());
    }
    println!(
        "DISAPPEARED pid={pid} elapsed_ms={}",
        before.elapsed().as_millis()
    );
    Ok(())
}
