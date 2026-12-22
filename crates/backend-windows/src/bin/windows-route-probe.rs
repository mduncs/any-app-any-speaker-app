//! Helper-only W1 proof. No nonzero samples before STEP1 passes.
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    if let Err(e) = probe::run() {
        eprintln!("FAIL: {e}");
        std::process::exit(1);
    }
}
#[cfg(windows)]
mod probe {
    use audio_types::*;
    use backend_windows::{Output, WindowsBackend};
    use std::{
        io::{BufRead, BufReader, Write},
        os::windows::process::CommandExt,
        process::{Child, ChildStdin, ChildStdout, Command, Stdio},
        time::{Duration, Instant},
    };
    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
    struct Helper {
        child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    }
    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
    impl Helper {
        fn start() -> Result<Self> {
            let exe = std::env::current_exe()?;
            let helper = exe
                .parent()
                .unwrap()
                .join("windows-routing-zero-helper.exe");
            std::fs::copy(exe, &helper)?;
            let mut child = Command::new(helper)
                .arg("--zero-helper")
                .creation_flags(0x08000000)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()?;
            let input = child.stdin.take().unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let mut helper = Self {
                child,
                input,
                output,
            };
            helper.read("READY")?;
            Ok(helper)
        }
        fn read(&mut self, expected: &str) -> Result<String> {
            let mut line = String::new();
            self.output.read_line(&mut line)?;
            if !line.starts_with(expected) {
                return Err(format!("Expected {expected}, received {line:?}").into());
            }
            println!("HELPER {}", line.trim());
            Ok(line)
        }
        fn send(&mut self, command: &str) -> Result<()> {
            writeln!(self.input, "{command}")?;
            self.input.flush()?;
            Ok(())
        }
    }
    fn helper(backend: &WindowsBackend) -> Result<()> {
        println!("READY {}", std::process::id());
        std::io::stdout().flush()?;
        let mut stream: Option<Output> = None;
        for line in std::io::stdin().lock().lines() {
            let line = line?;
            match line.as_str() {
                "OPEN" => {
                    stream = Some(backend.test_default_output()?);
                    println!("OPENED");
                }
                "CLOSE" => {
                    stream.take();
                    println!("CLOSED");
                }
                "SIGNAL" => {
                    let sessions = backend.test_sessions(std::process::id())?;
                    let steam = backend
                        .list_outputs()?
                        .into_iter()
                        .find(|o| {
                            o.display_name
                                .to_lowercase()
                                .contains("steam streaming speakers")
                        })
                        .ok_or("Steam missing")?;
                    if sessions.is_empty()
                        || sessions
                            .iter()
                            .any(|(id, active)| *active && *id != steam.id.0)
                    {
                        return Err(
                            "Signal refused: helper has an active session outside Steam".into()
                        );
                    }
                    stream.take();
                    let resolved = backend.test_default_id()?;
                    if resolved != steam.id {
                        return Err("The per-app default no longer resolves to Steam".into());
                    }
                    let mut signal_out = Output::steam_test_signal(&resolved)?;
                    let samples = signal();
                    let mut pos = 0;
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while pos < samples.len() && Instant::now() < deadline {
                        pos += signal_out.write(&samples[pos..]);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    if pos != samples.len() {
                        return Err("Signal output stalled".into());
                    }
                    std::thread::sleep(Duration::from_millis(400));
                    stream = Some(signal_out);
                    println!("PLAYED {pos}");
                }
                "STOP" => break,
                _ => return Err("Unknown helper command".into()),
            }
            std::io::stdout().flush()?;
        }
        Ok(())
    }
    // Exact L24 values, peak 511 / 2^23 = -84.30 dBFS (below -80).
    fn signal() -> Vec<f32> {
        let mut seed = 0x1234abceu32;
        (0..96_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                ((seed & 1023) as i32 - 512) as f32 / 8_388_608.0
            })
            .collect()
    }
    fn verify_virtual(backend: &WindowsBackend, pid: u32, steam: &OutputId) -> Result<()> {
        std::thread::sleep(Duration::from_millis(400));
        let sessions = backend.test_sessions(pid)?;
        println!("SESSIONS pid={pid} {sessions:?}");
        if !sessions
            .iter()
            .any(|(id, active)| id == &steam.0 && *active)
            || sessions
                .iter()
                .any(|(id, active)| id != &steam.0 && *active)
        {
            return Err(
                "Helper is not exclusively active on the virtual endpoint; no signal is permitted"
                    .into(),
            );
        }
        Ok(())
    }
    pub fn run() -> Result<()> {
        let backend = WindowsBackend::test_without_recovery()?;
        let args: Vec<_> = std::env::args().collect();
        if args.get(1).is_some_and(|a| a == "--policy-info") {
            println!("POLICY_IID {}", backend.test_policy_iid()?);
            return Ok(());
        }
        if args.get(1).is_some_and(|a| a == "--crash-settings") {
            let pid: u32 = args.get(2).ok_or("Helper PID missing")?.parse()?;
            let helper = std::env::current_exe()?
                .parent()
                .unwrap()
                .join("windows-routing-zero-helper.exe");
            let app = AppId(helper.to_string_lossy().to_lowercase());
            if !backend
                .list_apps()?
                .iter()
                .any(|a| a.id == app && a.pids.contains(&pid))
            {
                return Err("Crash probe accepts only its own zero-buffer helper".into());
            }
            let steam = backend
                .list_outputs()?
                .into_iter()
                .find(|o| {
                    o.display_name
                        .to_lowercase()
                        .contains("steam streaming speakers")
                })
                .ok_or("Steam missing")?;
            backend.test_route_pid(pid, &steam.id)?;
            backend.set_app_muted(&app, true)?;
            backend.set_app_volume(&app, 0.25)?;
            // Abrupt exit deliberately bypasses every destructor.
            std::process::exit(23);
        }
        if std::env::args().any(|a| a == "--zero-helper") {
            return helper(&backend);
        }
        let steam = backend
            .list_outputs()?
            .into_iter()
            .find(|o| {
                o.display_name
                    .to_lowercase()
                    .contains("steam streaming speakers")
            })
            .ok_or("Steam missing; stopping")?;
        let mut helper = Helper::start()?;
        let result = (|| -> Result<()> {
            let original = backend.test_policy(helper.child.id())?;
            println!("ORIGINAL_POLICY {original:?}");
            backend.test_route_pid(helper.child.id(), &steam.id)?;
            helper.send("OPEN")?;
            helper.read("OPENED")?;
            verify_virtual(&backend, helper.child.id(), &steam.id)?;
            println!("STEP1 PASS: zero-buffer default stream is exclusively on Steam");
            let helper_app = AppId(
                std::env::current_exe()?
                    .parent()
                    .unwrap()
                    .join("windows-routing-zero-helper.exe")
                    .to_string_lossy()
                    .to_lowercase(),
            );
            // Exercise the production capture option as an overlapping lease.
            let mut capture = backend.capture_stream(
                &CaptureTarget::App(helper_app.clone()),
                &CaptureOptions {
                    mute_locally: true,
                    ..CaptureOptions::default()
                },
            )?;
            helper.send("SIGNAL")?;
            let expected = signal();
            let mut received = Vec::new();
            let mut buffer = vec![0.0; 8192];
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                let n = capture.read(&mut buffer);
                received.extend_from_slice(&buffer[..n]);
                std::thread::sleep(Duration::from_millis(1));
            }
            helper.read("PLAYED")?;
            verify_virtual(&backend, helper.child.id(), &steam.id)?;
            let start = received
                .iter()
                .position(|s| *s != 0.0)
                .ok_or("Loopback signal is entirely zero")?;
            if received.len() < start + expected.len() {
                return Err(format!(
                    "Short capture: {} samples after first nonzero",
                    received.len() - start
                )
                .into());
            }
            let mismatches = received[start..start + expected.len()]
                .iter()
                .zip(&expected)
                .filter(|(a, b)| a.to_bits() != b.to_bits())
                .count();
            println!(
                "STEP2 samples={} mismatches={mismatches} stats={:?} peak_dbfs=-84.29",
                expected.len(),
                capture.stats()
            );
            if mismatches != 0 {
                return Err("Virtual-route process capture was not bit exact".into());
            }
            drop(capture);
            backend.test_restore_routes()?;
            if backend.test_policy(helper.child.id())? != original {
                return Err("Route did not restore the original policy".into());
            }
            helper.send("CLOSE")?;
            helper.read("CLOSED")?;
            helper.send("OPEN")?;
            helper.read("OPENED")?;
            std::thread::sleep(Duration::from_millis(300));
            let before = backend.test_sessions(helper.child.id())?;
            println!("STEP3 BEFORE {before:?}");
            if !before
                .iter()
                .any(|(id, active)| *id != steam.id.0 && *active)
            {
                return Err("Live-move helper did not start on the physical default".into());
            }
            backend.test_route_pid(helper.child.id(), &steam.id)?;
            std::thread::sleep(Duration::from_secs(1));
            let live = backend.test_sessions(helper.child.id())?;
            let moved = live.iter().any(|(id, active)| *id == steam.id.0 && *active)
                && !live.iter().any(|(id, active)| *id != steam.id.0 && *active);
            println!("STEP3 live_moved={moved} sessions={live:?}; ZERO BUFFERS ONLY");
            if !moved {
                helper.send("CLOSE")?;
                helper.read("CLOSED")?;
                helper.send("OPEN")?;
                helper.read("OPENED")?;
                verify_virtual(&backend, helper.child.id(), &steam.id)?;
                println!("STEP3 reopen moved to Steam; no live signal attempted");
            }
            backend.test_restore_routes()?;
            if backend.test_policy(helper.child.id())? != original {
                return Err("Second route did not restore original policy".into());
            }
            println!("STEP4 normal restore PASS policy={original:?}");
            // With no diagnostic pin, the final capture lease must restore on Drop.
            let route = backend.capture_stream(
                &CaptureTarget::App(helper_app.clone()),
                &CaptureOptions {
                    mute_locally: true,
                    ..CaptureOptions::default()
                },
            )?;
            if backend.test_policy(helper.child.id())? == original {
                return Err("Capture lease did not redirect the helper".into());
            }
            drop(route);
            if backend.test_policy(helper.child.id())? != original {
                return Err("Capture Drop did not restore the policy".into());
            }
            println!("STEP4 capture Drop restored original policy");
            let levels = backend.test_app_levels(&helper_app)?;
            {
                let scoped = WindowsBackend::test_without_recovery()?;
                scoped.test_route_pid(helper.child.id(), &steam.id)?;
                scoped.set_app_muted(&helper_app, true)?;
                scoped.set_app_volume(&helper_app, 0.25)?;
            }
            if backend.test_policy(helper.child.id())? != original
                || backend.test_app_levels(&helper_app)? != levels
            {
                return Err("Backend Drop did not restore policy and mixer".into());
            }
            println!("STEP4 backend Drop restored policy and mixer levels={levels:?}");
            let status = Command::new(std::env::current_exe()?)
                .args(["--crash-settings", &helper.child.id().to_string()])
                .creation_flags(0x08000000)
                .status()?;
            if status.code() != Some(23) {
                return Err(format!("Crash helper failed: {status}").into());
            }
            let crashed_policy = backend.test_policy(helper.child.id())?;
            let crashed_levels = backend.test_app_levels(&helper_app)?;
            println!("STEP4 after crash policy={crashed_policy:?} levels={crashed_levels:?}");
            if crashed_policy == original
                || crashed_levels.is_empty()
                || crashed_levels.iter().any(|v| *v != (true, 0.25))
            {
                return Err("Crash did not leave the expected journaled settings".into());
            }
            // A new production backend performs recovery at startup.
            let restarted = WindowsBackend::new()?;
            if restarted.recover()? != 0
                || restarted.test_policy(helper.child.id())? != original
                || restarted.test_app_levels(&helper_app)? != levels
            {
                return Err("Startup recovery did not restore every helper setting".into());
            }
            println!("STEP4 startup recovery PASS policy={original:?} levels={levels:?} pending=0");
            for e in Backend::take_errors(&backend) {
                println!("NOTICE {e}");
            }
            Ok(())
        })();
        // Restore while helper PID is still alive, even if STEP1 fails.
        backend.test_restore_routes()?;
        helper.send("STOP")?;
        helper.child.wait()?;
        result
    }
}
