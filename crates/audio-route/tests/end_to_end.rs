//! Silent process-level acceptance: build audio-routed before running this test.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
fn cli(dir: &Path, port: u16, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_audio-route"))
        .arg("--json")
        .arg("--data-dir")
        .arg(dir)
        .args(["--api-port", &port.to_string()])
        .args(args)
        .output()
        .unwrap()
}
fn value(dir: &Path, port: u16, args: &[&str]) -> Value {
    let output = cli(dir, port, args);
    assert!(
        output.status.success(),
        "CLI {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn wait_state(dir: &Path, port: u16, predicate: impl Fn(&Value) -> bool) -> Value {
    let started = Instant::now();
    let mut last = Value::Null;
    while started.elapsed() < Duration::from_secs(15) {
        let output = cli(dir, port, &["status"]);
        if output.status.success() {
            last = serde_json::from_slice(&output.stdout).unwrap();
            if predicate(&last) {
                return last;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    panic!("Timed out waiting for daemon state: {last}");
}
fn wait_saved(dir: &Path, predicate: impl Fn(&Value) -> bool) {
    let started = Instant::now();
    loop {
        if dir.join("saved").is_file()
            && fs::read(dir.join("state.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .is_some_and(|s| predicate(&s))
        {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "durable settings did not catch up"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn spawn(
    binary: &Path,
    dir: &Path,
    id: &str,
    api: u16,
    control: u16,
    media: u16,
    dial_only: bool,
) -> Daemon {
    fs::create_dir_all(dir).unwrap();
    let log = fs::File::create(dir.join("daemon.log")).unwrap();
    let mut command = Command::new(binary);
    command
        .arg("--data-dir")
        .arg(dir)
        .args([
            "--id",
            id,
            "--api-port",
            &api.to_string(),
            "--control-port",
            &control.to_string(),
            "--media-port",
            &media.to_string(),
            "--engine",
            "fake",
            "--backend",
            "null",
        ])
        .arg("--fake-peers")
        .arg(dir.join("peers.json"))
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    if dial_only {
        command.arg("--dial-only");
    }
    Daemon(
        command
            .spawn()
            .expect("Build audio-routed first, or set AUDIO_ROUTED_BIN."),
    )
}
fn http(port: u16, token: Option<&str>, path: &str, body: Option<&str>) -> String {
    http_host(port, token, "127.0.0.1", path, body)
}
fn http_host(port: u16, token: Option<&str>, host: &str, path: &str, body: Option<&str>) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or("");
    write!(stream, "{method} /v1/{path} HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}
fn next_event(reader: &mut BufReader<TcpStream>) -> Value {
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "SSE closed before state event"
        );
        if let Some(data) = line.strip_prefix("data: ") {
            return serde_json::from_str(data.trim()).unwrap();
        }
    }
}
fn peer(id: &str, control: u16, media: u16) -> Value {
    json!({"id":id,"name":id,"platform":"fake","address":"127.0.0.1","online":true,"user_id":"fake-user","control_port":control,"media_port":media})
}
#[test]
fn two_daemons_cli_dial_only_events_guards_fallback_and_restart() {
    let binary = std::env::var_os("AUDIO_ROUTED_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join(format!("audio-routed{}", std::env::consts::EXE_SUFFIX))
        });
    assert!(
        binary.is_file(),
        "Build audio-routed first, or set AUDIO_ROUTED_BIN."
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "cli-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    let a = root.join("a");
    let b = root.join("b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let ports: Vec<_> = (0..6).map(|_| free_port()).collect();
    assert_eq!(
        ports
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        6
    );
    let (api_a, control_a, media_a, api_b, control_b, media_b) =
        (ports[0], ports[1], ports[2], ports[3], ports[4], ports[5]);
    fs::write(
        a.join("peers.json"),
        json!([peer("b", control_b, media_b)]).to_string(),
    )
    .unwrap();
    fs::write(
        b.join("peers.json"),
        json!([peer("a", control_a, media_a)]).to_string(),
    )
    .unwrap();
    let daemon_a = spawn(&binary, &a, "a", api_a, control_a, media_a, false);
    let daemon_b = spawn(&binary, &b, "b", api_b, control_b, media_b, true);
    let state = wait_state(&a, api_a, |s| {
        s["apps"].as_array().is_some_and(|apps| apps.len() == 6)
    });
    wait_state(&b, api_b, |s| {
        s["apps"].as_array().is_some_and(|apps| apps.len() == 6)
    });
    assert!(
        TcpStream::connect(("127.0.0.1", control_b)).is_err(),
        "B has no inbound listener"
    );
    assert_eq!(value(&a, api_a, &["outputs"]).as_array().unwrap().len(), 2);
    assert_eq!(value(&a, api_a, &["apps"]).as_array().unwrap().len(), 6);
    let token = fs::read_to_string(a.join("api-token")).unwrap();
    assert!(
        http_host(api_a, Some(&token), "rebinding.example", "state", None)
            .starts_with("HTTP/1.1 403")
    );
    let levels = http(api_a, Some(&token), "levels", None);
    assert!(levels.starts_with("HTTP/1.1 200"));
    assert!(levels.contains("level_left"));
    assert!(!levels.contains("app_preferences"));
    assert!(http(api_a, None, "state", None).starts_with("HTTP/1.1 401"));
    assert!(http(api_a, Some("bad"), "state", None).starts_with("HTTP/1.1 401"));
    assert!(http(api_a, Some(&token), "app", Some("{broken")).starts_with("HTTP/1.1 400"));
    let mut stream = TcpStream::connect(("127.0.0.1", api_a)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    write!(
        stream,
        "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
        token.trim()
    )
    .unwrap();
    let mut events = BufReader::new(stream);
    let initial = next_event(&mut events);
    assert!(initial["revision"].as_u64().unwrap() >= state["revision"].as_u64().unwrap());
    let state = value(
        &a,
        api_a,
        &["route", "music", "b:default", "--profile", "watch"],
    );
    let route = &state["routes"][0];
    assert_eq!(route["state"], "active");
    assert_eq!(route["stats"]["media_port"], media_b);
    assert_eq!(route["profile"], "watch");
    loop {
        let event = next_event(&mut events);
        if event["revision"].as_u64().unwrap() >= state["revision"].as_u64().unwrap() {
            assert_eq!(event["routes"][0]["state"], "active");
            break;
        }
    }
    drop(events);
    let token_b = fs::read_to_string(b.join("api-token")).unwrap();
    assert!(http(
        api_b,
        Some(&token_b),
        "settings",
        Some("{\"enabled\":false}")
    )
    .starts_with("HTTP/1.1 200"));
    wait_state(&a, api_a, |s| s["routes"][0]["state"] == "fallback");
    assert!(http(
        api_b,
        Some(&token_b),
        "settings",
        Some("{\"enabled\":true}")
    )
    .starts_with("HTTP/1.1 200"));
    wait_state(&a, api_a, |s| s["routes"][0]["state"] == "active");
    // Command travels over the one link established by B's outbound dial.
    value(&a, api_a, &["--machine", "b", "volume", "music", "0.4"]);
    let state = value(&b, api_b, &["status"]);
    assert!(
        (state["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["machine_id"] == "b" && a["id"] == "music")
            .unwrap()["volume"]
            .as_f64()
            .unwrap()
            - 0.4)
            .abs()
            < 1e-6
    );
    value(&a, api_a, &["--machine", "b", "mute", "music", "on"]);
    value(&a, api_a, &["--machine", "b", "route", "music", "a"]);
    value(&a, api_a, &["--machine", "b", "unroute", "music"]);
    value(&a, api_a, &["private", "browser", "on"]);
    let refused = cli(&a, api_a, &["route", "browser", "b"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("private"));
    assert!(!cli(&a, api_a, &["rules", "feedback_guard", "off"])
        .status
        .success());
    // Mutation replies describe runtime truth; wait for the documented debounce
    // before demanding that a hard-killed daemon recover these durable settings.
    wait_saved(&b, |s| {
        s["settings"]["enabled"] == true
            && s["app_preferences"]["music"]["muted"] == true
            && s["routes"].as_array().is_some_and(|r| r.is_empty())
    });
    wait_saved(&a, |s| s["app_preferences"]["browser"]["private"] == true);
    // Exact child handle only; no other machine or process is disturbed.
    drop(daemon_b);
    let state = wait_state(&a, api_a, |s| {
        s["routes"].as_array().is_some_and(|r| {
            r.iter()
                .any(|r| r["source_machine_id"] == "a" && r["state"] == "fallback")
        })
    });
    let route = state["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["source_machine_id"] == "a")
        .unwrap();
    assert_eq!(route["effective_machine_id"], "a");
    assert_eq!(route["stats"]["fallback_gap_ms"], 0.0);
    assert!(value(&a, api_a, &["doctor"])
        .as_array()
        .unwrap()
        .iter()
        .any(|p| {
            let message = p["message"].as_str().unwrap();
            message.contains(if cfg!(windows) {
                "local playback preference was restored"
            } else {
                "playing on the original output"
            })
        }));
    let daemon_b = spawn(&binary, &b, "b", api_b, control_b, media_b, true);
    wait_state(&a, api_a, |s| {
        s["routes"].as_array().is_some_and(|r| {
            r.iter()
                .any(|r| r["source_machine_id"] == "a" && r["state"] == "active")
        })
    });
    let state = value(&a, api_a, &["status"]);
    assert_eq!(
        state["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["machine_id"] == "a" && a["id"] == "music")
            .unwrap()["profile"],
        "watch"
    );
    value(&a, api_a, &["unroute", "music"]);
    assert!(value(&a, api_a, &["status"])["routes"]
        .as_array()
        .unwrap()
        .is_empty());
    wait_saved(&a, |s| s["routes"].as_array().is_some_and(|r| r.is_empty()));
    drop(daemon_a);
    let daemon_a = spawn(&binary, &a, "a", api_a, control_a, media_a, false);
    wait_state(&a, api_a, |s| {
        s["apps"].as_array().is_some_and(|apps| apps.len() == 6)
    });
    assert_eq!(fs::read_to_string(a.join("api-token")).unwrap(), token);
    let state = value(&a, api_a, &["status"]);
    assert!(state["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["machine_id"] == "a" && a["id"] == "browser")
        .unwrap()["private"]
        .as_bool()
        .unwrap());
    value(&b, api_b, &["private", "browser", "on"]);
    // B was killed after a completed save; S1 permits idle-crash recovery.
    assert_eq!(
        value(&b, api_b, &["status"])["sharing_confirmation_required"],
        false
    );
    value(&b, api_b, &["route", "music", "a"]);
    let brought = value(&a, api_a, &["bring-here"]);
    assert!(brought["notice"]
        .as_str()
        .unwrap()
        .contains("private and stayed"));
    assert!(brought["routes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["source_machine_id"] == "b" && r["destination_machine_id"] == "a"));
    let readable = Command::new(env!("CARGO_BIN_EXE_audio-route"))
        .arg("--data-dir")
        .arg(&a)
        .args(["--api-port", &api_a.to_string(), "status"])
        .output()
        .unwrap();
    assert!(readable.status.success());
    assert!(String::from_utf8_lossy(&readable.stdout).starts_with("Sharing "));
    drop(daemon_a);
    drop(daemon_b);
}
