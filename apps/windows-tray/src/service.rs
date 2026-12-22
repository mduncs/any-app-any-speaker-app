use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    process::Child,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub struct ServiceChild {
    process: Option<Child>,
    stderr: Arc<Mutex<Vec<u8>>>,
    failure: Option<String>,
}

impl ServiceChild {
    pub fn running(&mut self) -> Result<bool, String> {
        if let Some(process) = self.process.as_mut() {
            match process
                .try_wait()
                .map_err(|_| "The sound service couldn't be checked.")?
            {
                None => return Ok(true),
                Some(_) => {
                    self.process = None;
                    let bytes = self
                        .stderr
                        .lock()
                        .map_err(|_| "The startup reply couldn't be read.")?;
                    self.failure = Some(exit_words(&String::from_utf8_lossy(&bytes)));
                }
            }
        }
        Ok(false)
    }

    pub fn track(&mut self, mut process: Child) {
        self.failure = None;
        self.stderr = Arc::default();
        if let Some(mut pipe) = process.stderr.take() {
            let tail = self.stderr.clone();
            std::thread::spawn(move || {
                let mut log = DiagnosticLog::for_service();
                let mut chunk = [0; 1024];
                while let Ok(count) = pipe.read(&mut chunk) {
                    if count == 0 {
                        break;
                    }
                    if let Ok(mut bytes) = tail.lock() {
                        bytes.extend_from_slice(&chunk[..count]);
                        let excess = bytes.len().saturating_sub(8192);
                        bytes.drain(..excess);
                    }
                    if let Some(log) = &mut log {
                        log.feed(&chunk[..count]);
                    }
                }
                if let Some(log) = &mut log {
                    log.feed(b"\n");
                }
            });
        }
        self.process = Some(process);
    }

    /// A start that never produced a child (the service is missing beside the app, say).
    pub fn fail(&mut self, words: String) {
        self.failure = Some(words);
    }

    pub fn failure(&mut self) -> Result<Option<String>, String> {
        self.running()?;
        if self.failure.is_some() {
            let bytes = self
                .stderr
                .lock()
                .map_err(|_| "The startup reply couldn't be read.")?;
            self.failure = Some(exit_words(&String::from_utf8_lossy(&bytes)));
        }
        Ok(self.failure.clone())
    }
}

// Stderr can contain raw paths, addresses and peer-supplied backend reports.
// Persist only known events, never arbitrary fields or fragments of a line.
// Failure to write is nonfatal: keep draining the pipe and serving the UI.
const LOG_LIMIT: u64 = 256 * 1024;
struct DiagnosticLog {
    directory: PathBuf,
    line: Vec<u8>,
}
impl DiagnosticLog {
    fn for_service() -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let directory = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("any-app-any-speaker")
            .join("logs");
        Some(Self {
            directory,
            line: Vec::new(),
        })
    }
    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\n' {
                let line = String::from_utf8_lossy(&self.line);
                if let Some(event) = diagnostic_event(line.trim_end()) {
                    let _ = self.append(&event);
                }
                self.line.clear();
            } else if self.line.len() < 2048 {
                self.line.push(byte);
            }
        }
    }
    fn append(&self, event: &str) -> std::io::Result<()> {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let record = format!("{time} {event}\n");
        fs::create_dir_all(&self.directory)?;
        let path = self.directory.join("audio-routed.log");
        if let Ok(info) = fs::symlink_metadata(&path) {
            if !info.is_file() {
                return Ok(());
            }
            if info.len() + record.len() as u64 > LOG_LIMIT {
                fs::rename(&path, self.directory.join("audio-routed.previous.log"))?;
            }
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(record.as_bytes())
    }
}

fn diagnostic_event(line: &str) -> Option<String> {
    if line.contains("panicked at") {
        return Some("service panic".into());
    }
    let text = line.strip_prefix("audio-routed: ")?;
    if let Some(media) = text.strip_prefix("media ") {
        match media {
            "worker_restarting" | "reopened" | "lost_binding" | "send_stalled" => {
                return Some(media.into())
            }
            _ => {
                let (kind, code) = media.split_once(" os_error=")?;
                if matches!(kind, "bind_failed" | "receive_failed") {
                    let code: i32 = code.parse().ok()?;
                    return Some(format!("{kind} os_error={code}"));
                }
                return None;
            }
        }
    }
    if text.starts_with("local API ") {
        Some("service ready".into())
    } else if text.starts_with("route=") {
        if text.contains(" receiving stream=") {
            Some("receiver started".into())
        } else if text.contains(" unhealthy:") {
            Some("receiver unhealthy".into())
        } else {
            Some("route stopped".into())
        }
    } else {
        // Unknown startup errors may also contain sensitive arguments.
        let code = text
            .split_once("(os error ")
            .and_then(|(_, tail)| tail.split_once(')'))
            .and_then(|(value, _)| value.parse::<i32>().ok());
        Some(code.map_or_else(
            || "service error".into(),
            |c| format!("service error os_error={c}"),
        ))
    }
}

// Translate known startup failures; never put raw daemon logs or paths in the UI.
fn exit_words(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if ["address already in use", "only one usage", "os error 10048", "os error 48", "os error 98"].iter().any(|word| lower.contains(word)) {
        "The sound service stopped because another program is using a port it needs. Close the other sound service or free that port, then Restart."
    } else if lower.contains("access is denied") || lower.contains("permission denied") {
        "The sound service stopped because it couldn't access its files or open a connection. Check its folder permissions, then Restart."
    } else if lower.contains("space") || lower.contains("disk full") {
        "The sound service stopped because it couldn't save its files. Free some disk space, then Restart."
    } else {
        "The sound service exited before it could stay connected. Check that audio-routed is installed correctly and its data folder is writable, then Restart."
    }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "subprocess fixture, invoked only by the lifecycle check"]
    fn exited_child_fixture() {
        eprintln!("{}", "x".repeat(20_000));
        eprintln!("audio-routed: Address already in use (os error 10048)");
        std::process::exit(1);
    }

    #[test]
    fn exited_child_is_reaped_and_its_bounded_reason_stays_available() {
        let mut service = ServiceChild::default();
        assert_eq!(service.failure().unwrap(), None);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                "service::tests::exited_child_fixture",
                "--nocapture",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        service.track(command.spawn().unwrap());
        let mut words = None;
        for _ in 0..200 {
            words = service.failure().unwrap();
            if words
                .as_deref()
                .is_some_and(|w| w.contains("another program is using a port"))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if let Some(mut child) = service.process.take() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("fixture did not exit");
        }
        assert!(words.unwrap().contains("another program is using a port"));
        assert!(service.stderr.lock().unwrap().len() <= 8192);
        assert_eq!(service.failure().unwrap(), service.failure().unwrap());
    }

    #[test]
    fn diagnostics_redact_partial_lines_and_rotate_within_the_limit() {
        let directory = std::env::temp_dir().join(format!("tray-log-test-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let mut log = DiagnosticLog {
            directory,
            line: Vec::new(),
        };
        log.feed(b"audio-routed: media bind_");
        log.feed(b"failed os_error=10048\naudio-routed: route=private unhealthy: private\n");
        log.feed(&vec![b'x'; 9000]);
        assert_eq!(log.line.len(), 2048);
        log.feed(b"private\naudio-routed: media bind_failed os_error=private\n");
        let current = log.directory.join("audio-routed.log");
        let written = fs::read_to_string(&current).unwrap();
        assert!(written.contains("bind_failed os_error=10048"));
        assert!(written.contains("receiver unhealthy"));
        assert!(!written.contains("private"));
        OpenOptions::new()
            .write(true)
            .open(&current)
            .unwrap()
            .set_len(LOG_LIMIT)
            .unwrap();
        log.feed(b"audio-routed: media reopened\n");
        assert_eq!(
            fs::metadata(log.directory.join("audio-routed.previous.log"))
                .unwrap()
                .len(),
            LOG_LIMIT
        );
        assert!(fs::read_to_string(&current)
            .unwrap()
            .ends_with("reopened\n"));
        fs::remove_dir_all(log.directory).unwrap();
    }

    #[test]
    fn child_failures_are_words_without_raw_logs() {
        for detail in [
            "Address already in use (os error 10048)",
            "Only one usage of each socket address",
            "os error 48",
            "os error 98",
        ] {
            assert!(exit_words(detail).contains("another program is using a port"));
        }
        assert!(exit_words("permission denied").contains("folder permissions"));
        assert!(exit_words("disk full").contains("disk space"));
        assert!(!exit_words("secret-token: internal panic").contains("secret-token"));
    }
}
