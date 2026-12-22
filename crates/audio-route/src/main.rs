use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, IsTerminal, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    path::PathBuf,
    time::Duration,
};

fn data_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let root = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .ok_or("APPDATA is not set.")?;
    #[cfg(not(windows))]
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME is not set.")?
        .join("Library/Application Support");
    Ok(root.join("any-app-any-speaker"))
}
fn main() {
    if let Err(error) = run() {
        eprintln!("audio-route: {error}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    let mut flags = BTreeMap::new();
    let mut args = std::env::args().skip(1);
    let mut words = vec![];
    while let Some(word) = args.next() {
        if word == "--help" || word == "-h" {
            println!("audio-route [--json] [--data-dir PATH] [--api-port PORT] [--machine ID] COMMAND\n  status | apps | inputs | outputs | levels | doctor | bring-here | rules [SWITCH on|off]\n  route APP MACHINE[:OUTPUT] [--profile live|watch|listen]\n  unroute APP [MACHINE[:OUTPUT]]\n  route-local APP OUTPUT [--profile live|watch|listen] (local names or IDs)\n  unroute-local APP [OUTPUT]\n  send-input INPUT MACHINE:OUTPUT [--profile live|watch|listen]\n  stop-input INPUT\n  input-feeds | receive-input SOURCE_MACHINE (pipe stdout: 16 kHz mono s16le, no speaker)\n  volume APP 0..1 | mute APP [on|off] | private APP [on|off]\n  nearby start|approve|cancel|resume|forget (approve reads the matching number on stdin)\n  forget-peer MACHINE (local trusted-key repair after checking the peer)\n  shutdown-if-idle (local daemon only; for a coordinated upgrade)\nReadable output by default; --json for scripts. --machine selects an app's owner. Inputs must be sent on their own computer. Select headphones near a microphone to avoid feedback.");
            return Ok(());
        }
        if word.starts_with("--") {
            if ![
                "--data-dir",
                "--api-port",
                "--machine",
                "--profile",
                "--json",
            ]
            .contains(&word.as_str())
            {
                return Err(format!("Unknown option: {word}"));
            }
            if word == "--json" {
                flags.insert(word, String::new());
                continue;
            }
            flags.insert(
                word.clone(),
                args.next()
                    .ok_or_else(|| format!("{word} needs a value."))?,
            );
        } else {
            words.push(word);
        }
    }
    let directory = flags
        .get("--data-dir")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(data_dir)?;
    let token = std::fs::read_to_string(directory.join("api-token")).map_err(|_| {
        "Could not read the API token. Start audio-routed or choose its --data-dir.".to_string()
    })?;
    let port = flags
        .get("--api-port")
        .map(|p| {
            p.parse::<u16>()
                .map_err(|_| "Invalid API port.".to_string())
        })
        .unwrap_or(Ok(47312))?;
    let command = words
        .first()
        .map(String::as_str)
        .ok_or("A command is required. Use --help.")?;
    if command == "receive-input" && words.len() == 2 {
        if std::io::stdout().is_terminal() || flags.contains_key("--json") {
            return Err("Pipe receive-input to an audio reader. It writes raw PCM, not terminal text or JSON.".into());
        }
        return receive_input(port, &token, &words[1]);
    }
    if [
        "status",
        "apps",
        "inputs",
        "input-feeds",
        "outputs",
        "doctor",
        "levels",
    ]
    .contains(&command)
        && words.len() == 1
        || command == "rules" && words.len() == 1
    {
        let value = request(port, &token, "GET", command, None)?;
        if command == "status" && !flags.contains_key("--json") {
            let routes = value["routes"].as_array().map(|r| r.len()).unwrap_or(0);
            let media_down = value["machines"]
                .as_array()
                .is_some_and(|machines| machines.iter().any(|m| m["media_available"] == false));
            let peers = value["machines"]
                .as_array()
                .map(|m| {
                    m.iter()
                        .filter(|m| m["is_self"] != true && m["connected"] == true)
                        .count()
                })
                .unwrap_or(0);
            println!(
                "Sharing {}. Control connections: {peers}. Routes: {routes}.",
                if value["settings"]["enabled"] == false {
                    "paused"
                } else if media_down {
                    "on. Audio connection unavailable. Retrying"
                } else {
                    "on"
                }
            );
            if let Some(problems) = value["problems"].as_array() {
                for problem in problems.iter().take(3) {
                    if let Some(message) = problem["message"].as_str() {
                        println!("{message}");
                    }
                }
            }
        } else {
            display(&value, flags.contains_key("--json"))?;
        }
        return Ok(());
    }
    let state = request(port, &token, "GET", "state", None)?;
    let owner = flags
        .get("--machine")
        .cloned()
        .unwrap_or_else(|| state["this_machine_id"].as_str().unwrap_or("").into());
    let (path, body) = match command {
        "nearby"
            if words.len() == 2
                && matches!(words[1].as_str(), "start" | "cancel" | "resume" | "forget") =>
        {
            ("nearby", json!({"action":&words[1]}))
        }
        "nearby" if words.len() == 2 && words[1] == "approve" => {
            // Keep comparison digits out of process arguments and history.
            let mut code = String::new();
            std::io::stdin()
                .read_line(&mut code)
                .map_err(|_| "Check the number on the other computer.")?;
            ("nearby", json!({"action":"approve","code":code.trim()}))
        }
        "shutdown-if-idle" if words.len() == 1 && !flags.contains_key("--machine") => {
            // Use the same graceful endpoint as Quit. Check both configured
            // routes and the live engine snapshot; fail closed on an older
            // daemon returning an unknown state. This is not an atomic lock.
            let levels = request(port, &token, "GET", "levels", None)?;
            if !state["routes"].as_array().is_some_and(Vec::is_empty)
                || !levels["routes"].as_array().is_some_and(Vec::is_empty)
                || levels["inputs"].as_array().is_some_and(|v| !v.is_empty())
                || state["input_feeds"]
                    .as_array()
                    .is_some_and(|v| !v.is_empty())
            {
                return Err("Sound service not idle. No shutdown requested.".into());
            }
            ("shutdown", json!({}))
        }
        "forget-peer" if words.len() == 2 => ("forget-peer", json!({"machine_id":words[1]})),
        "bring-here" if words.len() == 1 => ("bring-here", json!({"machine_id":owner})),
        "send-input" if words.len() == 3 => {
            let (machine, output) = target(&words[2]);
            let output = output
                .filter(|s| !s.is_empty())
                .ok_or("Choose a specific remote MACHINE:OUTPUT. See audio-route outputs.")?;
            (
                "input",
                json!({"action":"send","machine_id":owner,"input_id":words[1],
                "destination_machine_id":machine,"output_id":output,"profile":flags.get("--profile")}),
            )
        }
        "stop-input" if words.len() == 2 => (
            "input",
            json!({"action":"stop","machine_id":owner,"input_id":words[1]}),
        ),
        "route-local" | "unroute-local" => {
            let start = command == "route-local";
            if flags.contains_key("--machine")
                || (!start && flags.contains_key("--profile"))
                || !(words.len() == 3 || !start && words.len() == 2)
            {
                return Err("Use route-local APP OUTPUT [--profile live|watch|listen] or unroute-local APP [OUTPUT] on the app's computer.".into());
            }
            let app = local_id(&state, "apps", &words[1])?;
            let mut body = json!({"machine_id":owner,"app_id":app,"destination_machine_id":owner});
            if let Some(output) = words.get(2) {
                body["output_id"] = local_id(&state, "outputs", output)?.into();
            }
            if let Some(profile) = flags.get("--profile") {
                body["profile"] = profile.clone().into();
            }
            (if start { "route" } else { "unroute" }, body)
        }
        "route" if words.len() == 3 => {
            let (machine, output) = target(&words[2]);
            let mut body =
                json!({"machine_id":owner,"app_id":words[1],"destination_machine_id":machine});
            if let Some(output) = output {
                body["output_id"] = output.into();
            }
            if let Some(profile) = flags.get("--profile") {
                body["profile"] = profile.clone().into();
            }
            ("route", body)
        }
        "unroute" if (2..=3).contains(&words.len()) => {
            let mut body = json!({"machine_id":owner,"app_id":words[1]});
            if words.len() == 3 {
                let (machine, output) = target(&words[2]);
                body["destination_machine_id"] = machine.into();
                if let Some(output) = output {
                    body["output_id"] = output.into();
                }
            }
            ("unroute", body)
        }
        "volume" if words.len() == 3 => {
            let volume: f64 = words[2]
                .parse()
                .map_err(|_| "Volume must be between 0 and 1.")?;
            if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
                return Err("Volume must be between 0 and 1.".into());
            }
            (
                "app",
                json!({"machine_id":owner,"app_id":words[1],"volume":volume}),
            )
        }
        "mute" | "private" if (2..=3).contains(&words.len()) => {
            let field = if command == "mute" {
                "muted"
            } else {
                "private"
            };
            let value = if words.len() == 3 {
                boolean(&words[2])?
            } else {
                !state["apps"]
                    .as_array()
                    .and_then(|apps| {
                        apps.iter()
                            .find(|a| a["machine_id"] == owner && a["id"] == words[1])
                    })
                    .and_then(|app| app[field].as_bool())
                    .ok_or("This app is no longer available.")?
            };
            let mut body = json!({"machine_id":owner,"app_id":words[1]});
            body[field] = value.into();
            ("app", body)
        }
        "rules" if words.len() == 3 => {
            let mut body = json!({});
            body[&words[1]] = boolean(&words[2])?.into();
            ("rules", body)
        }
        _ => return Err("Invalid command or arguments. Use --help.".into()),
    };
    let value = request(port, &token, "POST", path, Some(body))?;
    display(&value, flags.contains_key("--json"))?;
    Ok(())
}
fn display(value: &Value, json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if let Some(notice) = value["notice"].as_str() {
        println!("{notice}");
    }
    if let Some(machines) = value["machines"].as_array() {
        println!(
            "Sharing {}",
            if value["settings"]["enabled"] == false {
                "paused"
            } else {
                "on"
            }
        );
        for machine in machines {
            println!(
                "{} ({}) - {}",
                machine["name"].as_str().unwrap_or("Machine"),
                machine["id"].as_str().unwrap_or(""),
                if machine["online"] == true {
                    "online"
                } else {
                    "offline"
                }
            );
        }
        if let Some(routes) = value["routes"].as_array() {
            for route in routes {
                println!(
                    "{} -> {}:{} - {}",
                    route["app_id"].as_str().unwrap_or(""),
                    route["destination_machine_id"].as_str().unwrap_or(""),
                    route["output_id"].as_str().unwrap_or(""),
                    route["state"].as_str().unwrap_or("")
                );
            }
            if routes.is_empty() {
                println!("Sound plays at home.");
            }
        }
        if let Some(problems) = value["problems"].as_array() {
            for problem in problems {
                if let Some(message) = problem["message"].as_str() {
                    println!("{message}");
                }
            }
        }
    } else if let Some(items) = value.as_array() {
        if items.is_empty() {
            println!("None.");
        }
        for item in items {
            if let Some(message) = item["message"].as_str() {
                println!("{message}");
            } else {
                println!(
                    "{} ({}){}{}",
                    item["name"].as_str().unwrap_or("Item"),
                    item["id"].as_str().unwrap_or(""),
                    item["machine_id"]
                        .as_str()
                        .map(|m| format!(" - {m}"))
                        .unwrap_or_default(),
                    if item["temporary"] == true {
                        " - temporary"
                    } else {
                        ""
                    }
                );
            }
        }
    } else if let Some(object) = value.as_object() {
        for (name, value) in object {
            println!(
                "{name}: {}",
                if value == true {
                    "on".into()
                } else if value == false {
                    "off".into()
                } else {
                    value.to_string()
                }
            );
        }
    }
    Ok(())
}
/// Resolve only a local inventory item. Exact IDs take precedence, otherwise
/// require one complete display name. Never guess a device from a substring.
fn local_id(state: &Value, kind: &str, text: &str) -> Result<String, String> {
    let owner = state["this_machine_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Cannot identify this computer.")?;
    let items = state[kind]
        .as_array()
        .ok_or("No inventory yet. Try again.")?;
    let matches = items
        .iter()
        .filter(|item| item["machine_id"] == owner)
        .filter_map(|item| {
            let id = item["id"].as_str().filter(|s| !s.is_empty())?;
            Some((id, item["name"].as_str().unwrap_or("")))
        });
    if let Some((id, _)) = matches.clone().find(|(id, _)| *id == text) {
        return Ok(id.to_owned());
    }
    let mut named =
        matches.filter(|(_, name)| !text.trim().is_empty() && name.eq_ignore_ascii_case(text));
    match (named.next(), named.next()) {
        (Some((id, _)), None) => Ok(id.to_owned()),
        (None, _) => Err(format!(
            "No local match. Use a name or ID from audio-route {kind}."
        )),
        _ => Err(format!(
            "More than one local match. Use the ID from audio-route {kind}."
        )),
    }
}

#[test]
fn local_names_require_one_local_match_and_exact_ids_win() {
    let inventory = json!({"this_machine_id":"a","outputs":[
        {"id":"usb:1","name":"Desk","machine_id":"a"},
        {"id":"usb:2","name":"Desk","machine_id":"a"},
        {"id":"tap","name":"BlackHole 2ch","machine_id":"a"},
        {"id":"other","name":"BlackHole 2ch","machine_id":"b"},
        {"id":"speaker","name":"tap","machine_id":"a"}
    ]});
    let resolve = |s| local_id(&inventory, "outputs", s);
    assert_eq!(resolve("blackhole 2ch").unwrap(), "tap");
    assert_eq!(resolve("tap").unwrap(), "tap");
    assert_eq!(resolve("usb:2").unwrap(), "usb:2");
    for invalid in ["Desk", "BlackHole", "other", ""] {
        assert!(resolve(invalid).is_err());
    }
}

fn target(text: &str) -> (&str, Option<&str>) {
    text.split_once(':')
        .map(|(m, o)| (m, Some(o)))
        .unwrap_or((text, None))
}
fn boolean(text: &str) -> Result<bool, String> {
    match text {
        "on" | "true" => Ok(true),
        "off" | "false" => Ok(false),
        _ => Err("Use on or off.".into()),
    }
}
/// HTTP/1.0 on the streaming path gives a close-delimited body, not chunk
/// headers interleaved with samples. Never print any status text to stdout.
fn receive_input(port: u16, token: &str, source: &str) -> Result<(), String> {
    let socket = connect(
        port,
        token,
        "POST",
        "input-feed",
        Some(json!({"source_machine_id":source})),
        "1.0",
    )?;
    socket
        .set_read_timeout(Some(Duration::from_secs(125)))
        .map_err(|e| e.to_string())?;
    let mut stream = BufReader::new(socket);
    let mut header = String::new();
    while !header.ends_with("\r\n\r\n") {
        if header.len() > 16_384
            || stream
                .by_ref()
                .take(16_384)
                .read_line(&mut header)
                .map_err(|e| e.to_string())?
                == 0
        {
            return Err("The audio reader returned an invalid response.".into());
        }
    }
    if header.split_whitespace().nth(1) != Some("200") {
        let body: Value = serde_json::from_reader(stream.take(65_536)).unwrap_or_default();
        return Err(body["error"]["message"]
            .as_str()
            .unwrap_or("Could not open the audio reader.")
            .into());
    }
    let header = header.to_ascii_lowercase();
    if header.contains("transfer-encoding:")
        || !header.contains("x-audio-format: s16le\r\n")
        || !header.contains("x-audio-rate: 16000\r\n")
        || !header.contains("x-audio-channels: 1\r\n")
    {
        return Err("The audio reader returned an unsupported format.".into());
    }
    eprintln!("Waiting for Send on the source computer. Output: 16 kHz mono signed 16-bit PCM, little-endian.");
    let mut stdout = std::io::stdout().lock();
    let mut buffer = [0u8; 3200];
    loop {
        let n = stream.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }
        stdout
            .write_all(&buffer[..n])
            .and_then(|_| stdout.flush())
            .map_err(|e| e.to_string())?;
    }
}
fn connect(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    version: &str,
) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect_timeout(
        &SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(2),
    )
    .map_err(|_| "Could not connect to audio-routed. Check that it is running.".to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let body = body.map(|v| v.to_string()).unwrap_or_default();
    let token = token.trim();
    if !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("The API token file is invalid.".into());
    }
    write!(stream, "{method} /v1/{path} HTTP/{version}\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).map_err(|e| e.to_string())?;
    Ok(stream)
}
/// Minimal HTTP/1.1 JSON client. The CLI has no engine or backend dependency.
fn request(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    let stream = connect(port, token, method, path, body, "1.1")?;
    let mut response = vec![];
    let read = stream.take(2 * 1024 * 1024).read_to_end(&mut response);
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("The daemon sent an invalid HTTP response.")?;
    let header = std::str::from_utf8(&response[..split]).map_err(|e| e.to_string())?;
    // A service can exit after writing shutdown's final JSON but before
    // the OS gives the client a clean EOF. Only accept an exact, complete
    // response; never retry a mutation or infer success from disconnection.
    if let Err(e) = read {
        let size = header
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, n)| n.trim().parse::<usize>().ok());
        if path != "shutdown"
            || e.kind() != std::io::ErrorKind::ConnectionReset
            || size != Some(response.len() - split - 4)
        {
            return Err(e.to_string());
        }
    }
    let code = header
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or("Missing HTTP status.")?;
    let value: Value = serde_json::from_slice(&response[split + 4..])
        .map_err(|e| format!("The daemon sent invalid JSON: {e}"))?;
    if code != "200" {
        return Err(value["error"]["message"]
            .as_str()
            .unwrap_or("The daemon rejected the request.")
            .into());
    }
    Ok(value)
}
