//! An explicit Steam-only, below -90 dBFS capture instrument. Never a product app.
#[cfg(not(windows))]
fn main() {
    eprintln!("The Steam capture helper is Windows-only.");
}
#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("capture-helper: {error}");
        std::process::exit(1);
    }
}
#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--check-gain") {
        return check_gain();
    }
    use audio_types::{Backend, RenderStream};
    use std::{
        io::{BufRead, Write},
        sync::mpsc,
        time::Duration,
    };
    let frames: u64 = std::env::args()
        .nth(1)
        .ok_or("Supply the exact signal frame count.")?
        .parse()?;
    if frames == 0 || frames > 48_000 * 600 {
        return Err("Frame count must be between one and ten minutes.".into());
    }
    let backend = backend_windows::WindowsBackend::test_without_recovery()?;
    let output = backend
        .list_outputs()?
        .into_iter()
        .find(|o| {
            o.is_virtual
                && o.display_name
                    .to_lowercase()
                    .contains("steam streaming speakers")
        })
        .ok_or("Steam Streaming Speakers is unavailable; no output was opened.")?;
    let mut stream = backend_windows::Output::steam_test_signal(&output.id)?;
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if let Ok(line) = line {
                let _ = send.send(line);
            } else {
                break;
            }
        }
    });
    println!("READY {}", std::process::id());
    std::io::stdout().flush()?;
    let signal = audio_harness::Signal {
        mode: audio_harness::SignalMode::LowMusic,
        ..Default::default()
    };
    let mut position = 0;
    let mut playing = false;
    let mut announced = false;
    let go_file = std::env::args().nth(2).map(std::path::PathBuf::from);
    loop {
        if !playing && go_file.as_ref().is_some_and(|path| path.is_file()) {
            playing = true;
        }
        if let Ok(command) = receive.try_recv() {
            match command.trim() {
                "PLAY" => playing = true,
                "STOP" => return Ok(()),
                _ => return Err("Use PLAY or STOP on stdin.".into()),
            }
        }
        let count = (stream.writable() / 2).min(480);
        if count > 0 {
            let signal_count = if playing {
                ((frames - position) as usize).min(count)
            } else {
                0
            };
            let mut samples = signal.frames(position, signal_count);
            samples.resize(count * 2, 0.);
            if stream.write(&samples) != samples.len() {
                return Err("The virtual output refused a complete write.".into());
            }
            position += signal_count as u64;
            if playing && position == frames && !announced {
                println!("QUEUED {position}");
                std::io::stdout().flush()?;
                announced = true;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(windows)]
fn check_gain() -> Result<(), Box<dyn std::error::Error>> {
    use audio_types::*;
    use std::{
        io::{BufRead, BufReader, Write},
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let binary = std::env::current_exe()?.with_file_name("gain-check-source.exe");
    std::fs::copy(std::env::current_exe()?, &binary)?;
    let backend = backend_windows::WindowsBackend::test_without_recovery()?;
    let mut child = Child(
        Command::new(&binary)
            .arg("48000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .creation_flags(0x08000000)
            .spawn()?,
    );
    let mut output = BufReader::new(child.0.stdout.take().unwrap());
    let mut ready = String::new();
    output.read_line(&mut ready)?;
    if !ready.starts_with("READY ") {
        return Err("The explicit Steam helper did not start.".into());
    }
    let app = AppId(binary.to_string_lossy().to_lowercase());
    backend.set_app_volume(&app, 0.5)?;
    let mut capture = backend.capture(
        &CaptureTarget::App(app.clone()),
        &CaptureOptions {
            mute_locally: false,
            ..CaptureOptions::default()
        },
    )?;
    writeln!(child.0.stdin.as_mut().unwrap(), "PLAY")?;
    child.0.stdin.as_mut().unwrap().flush()?;
    let mut samples = vec![];
    let mut buffer = vec![0.; 8192];
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let n = capture.read(&mut buffer);
        samples.extend_from_slice(&buffer[..n]);
        std::thread::sleep(Duration::from_millis(1));
    }
    let signal = audio_harness::Signal {
        mode: audio_harness::SignalMode::LowMusic,
        ..Default::default()
    }
    .frames(0, 48000);
    let half: Vec<_> = signal.iter().map(|s| s * 0.5).collect();
    let raw = samples.windows(signal.len()).any(|s| s == signal);
    let scaled = samples.windows(half.len()).any(|s| s == half);
    let stats = capture.stats();
    drop(capture);
    backend.set_app_volume(&app, 1.)?;
    drop(backend);
    writeln!(child.0.stdin.as_mut().unwrap(), "STOP")?;
    child.0.stdin.as_mut().unwrap().flush()?;
    child.0.wait()?;
    println!(
        "{}",
        serde_json::json!({"frames":48000,"raw_match":raw,"half_gain_match":scaled,"overruns":stats.overrun_frames,"glitches":stats.glitches})
    );
    if raw == scaled || stats.overrun_frames > 0 {
        return Err("The captured session gain was not unambiguous.".into());
    }
    Ok(())
}
