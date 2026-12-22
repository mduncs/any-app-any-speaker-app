use route_control::{
    api::{self, Service},
    discovery, peer, storage, Controller, Engine, FakeEngine, Machine, State,
};
use std::{collections::BTreeMap, net::IpAddr, path::PathBuf, time::Duration};
mod backend;
mod cable;
#[cfg(windows)]
mod console;
mod delay;
mod media;
mod null;
mod power;
mod rate;
mod replay;

fn options() -> Result<BTreeMap<String, String>, String> {
    let mut values = BTreeMap::new();
    let mut args = std::env::args().skip(1);
    while let Some(key) = args.next() {
        if key == "--help" {
            println!("audio-routed [--backend native|null] [--data-dir PATH] [--api-port 47312] [--control-port 47310] [--media-port 47311]\n  Outputs are digitally silent unless --audible is explicitly supplied by the app.\n  Instrument: --test-source --verify; same-PC tailnet: --id ID --local-peer ID:CONTROL:MEDIA\n  Control fixtures: --engine fake --backend null --fake-peers FILE --id ID\n  Read-only discovery: --check-discovery; dial-out only: --dial-only");
            std::process::exit(0);
        }
        if [
            "--check-discovery",
            "--dial-only",
            "--audible",
            "--test-source",
            "--verify",
        ]
        .contains(&key.as_str())
        {
            values.insert(key, String::new());
            continue;
        }
        if ![
            "--engine",
            "--backend",
            "--data-dir",
            "--api-port",
            "--control-port",
            "--media-port",
            "--fake-peers",
            "--id",
            "--name",
            "--address",
            "--mac-address",
            "--local-peer",
            "--proof-peer-ports",
            "--proof-nearby",
            "--verify-low-frames",
            "--test-events",
        ]
        .contains(&key.as_str())
        {
            return Err(format!("Unknown option: {key}"));
        }
        let value = args.next().ok_or_else(|| format!("{key} needs a value."))?;
        if values.insert(key.clone(), value).is_some() {
            return Err(format!("{key} was supplied twice."));
        }
    }
    Ok(values)
}

fn port(options: &BTreeMap<String, String>, name: &str, default: u16) -> Result<u16, String> {
    options
        .get(name)
        .map(|v| {
            v.parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(|| format!("{name} must be a port from 1 to 65535."))
        })
        .unwrap_or(Ok(default))
}
#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("audio-routed: {error}");
        std::process::exit(1);
    }
}
async fn run() -> Result<(), String> {
    let options = options()?;
    if options.contains_key("--check-discovery") {
        let machines = discovery::discover().await?;
        println!(
            "Verified {} computers owned by the same tailnet user ({} online).",
            machines.len(),
            machines.iter().filter(|m| m.online).count()
        );
        return Ok(());
    }
    if options
        .get("--engine")
        .is_some_and(|v| !["fake", "real"].contains(&v.as_str()))
        || options
            .get("--backend")
            .is_some_and(|v| !["null", "native"].contains(&v.as_str()))
    {
        return Err("Choose --engine real|fake and --backend native|null.".into());
    }
    let fake = options.contains_key("--fake-peers");
    let local_instances = options.contains_key("--local-peer");
    if !fake
        && !local_instances
        && ["--id", "--address", "--name"]
            .iter()
            .any(|k| options.contains_key(*k))
    {
        return Err("Identity overrides require explicit --fake-peers test mode.".into());
    }
    if options.contains_key("--test-events")
        && (!(fake || local_instances)
            || !options.contains_key("--test-source")
            || audibility(&options) != audio_types::Audibility::DigitalSilence)
    {
        return Err(
            "Test events require isolated test-source instances with digital silence.".into(),
        );
    }
    let api_port = port(&options, "--api-port", 47312)?;
    // Claim the API before recovering saved routes or opening devices. A
    // second Start must not alter playback owned by the existing daemon.
    let control_port = port(&options, "--control-port", 47310)?;
    let media_port = port(&options, "--media-port", 47311)?;
    let proof_ports = proof_peer_ports(&options, [api_port, control_port, media_port])?;
    let offline_test = options.get("--proof-nearby");
    if let Some(addr) = offline_test {
        if fake
            || local_instances
            || !options.contains_key("--test-source")
            || !options.contains_key("--verify")
            || !options.contains_key("--data-dir")
            || options.get("--backend").is_none_or(|b| b != "null")
            || [api_port, control_port, media_port]
                .iter()
                .any(|p| *p < 50000)
            || !(addr == "auto"
                || addr
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_private() || ip.is_link_local()))
        {
            return Err("Nearby proof needs isolated ports, data, silent verification and a private local interface or auto.".into());
        }
    }
    let api_listener = api::bind(api_port).await?;
    let mut instance_node_id = None;
    let mut startup_problem = None;
    let mut machines = if fake {
        let id = options
            .get("--id")
            .ok_or("Fake instances require --id.")?
            .clone();
        let address: IpAddr = options
            .get("--address")
            .map(|v| v.as_str())
            .unwrap_or("127.0.0.1")
            .parse()
            .map_err(|_| "Invalid fake address.")?;
        if !address.is_loopback() {
            return Err("Fake instances bind loopback only.".into());
        }
        let mut machines: Vec<Machine> = serde_json::from_slice(
            &std::fs::read(&options["--fake-peers"]).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        if machines.iter().any(|m| {
            !m.address.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                || m.user_id != "fake-user"
                || m.id == id
        }) {
            return Err(
                "Fake peers must have distinct IDs, user_id fake-user and loopback addresses."
                    .into(),
            );
        }
        for machine in &mut machines {
            machine.is_self = false;
            machine.connected = false;
        }
        machines.push(Machine {
            media_available: None,
            console_locked: false,
            network: None,
            id: id.clone(),
            name: options.get("--name").cloned().unwrap_or(id),
            platform: std::env::consts::OS.into(),
            address: address.to_string(),
            online: true,
            enabled: true,
            connected: true,
            is_self: true,
            user_id: "fake-user".into(),
            mac_address: None,
            link: "fake".into(),
            control_port,
            media_port,
        });
        machines
    } else {
        let discovered = match if offline_test.is_some() {
            Err("Account-free local proof.".to_string())
        } else {
            discovery::discover().await
        } {
            Ok(machines) => machines,
            Err(error) => {
                startup_problem = Some(error);
                vec![Machine {
                    media_available: None,
                    console_locked: false,
                    network: None,
                    id: "waiting-for-tailscale".into(),
                    name: "This computer".into(),
                    platform: std::env::consts::OS.into(),
                    address: "100.64.0.0".into(),
                    online: false,
                    enabled: true,
                    connected: false,
                    is_self: true,
                    user_id: "unverified".into(),
                    mac_address: None,
                    link: "local".into(),
                    control_port,
                    media_port,
                }]
            }
        };
        if local_instances {
            // Two real daemons on this PC, using its actual tailnet IP. They
            // still authorize the physical node through whois and sign proofs.
            let mut own = discovered
                .into_iter()
                .find(|m| m.is_self)
                .ok_or("Local identity is missing.")?;
            instance_node_id = Some(own.id.clone());
            own.id = options
                .get("--id")
                .ok_or("Local instances require --id.")?
                .clone();
            own.name = options
                .get("--name")
                .cloned()
                .unwrap_or_else(|| own.id.clone());
            let parts: Vec<_> = options["--local-peer"].split(':').collect();
            if parts.len() != 3 || parts[0] == own.id {
                return Err(
                    "Use --local-peer ID:CONTROL_PORT:MEDIA_PORT with a different ID.".into(),
                );
            }
            let mut other = own.clone();
            other.id = parts[0].into();
            other.name = parts[0].into();
            other.is_self = false;
            other.connected = false;
            other.control_port = parts[1]
                .parse()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("Invalid local peer control port.")?;
            other.media_port = parts[2]
                .parse()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("Invalid local peer media port.")?;
            vec![own, other]
        } else {
            discovered
        }
    };
    apply_proof_ports(&mut machines, proof_ports);
    let own = machines
        .iter_mut()
        .find(|m| m.is_self)
        .ok_or("Local identity is missing.")?;
    own.control_port = control_port;
    own.media_port = media_port;
    if !fake {
        own.mac_address = peer::local_wake_interfaces()
            .ok()
            .and_then(|interfaces| interfaces.first().map(|i| i.mac.clone()));
    }
    if let Some(mac) = options.get("--mac-address") {
        peer::parse_mac(mac)?;
        own.mac_address = Some(mac.clone());
    }
    let own = own.clone();
    let directory = options
        .get("--data-dir")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(storage::default_data_dir)?;
    let token = storage::token(&directory)?;
    let _directory_lock = storage::lock(&directory)?;
    let fresh_identity = !directory.join("daemon-identity").exists();
    storage::identity(&directory)?;
    let mut state = match storage::load(&directory) {
        Ok(Some(state)) => state,
        Ok(None) => {
            let mut state = State::new(own.clone());
            state.sharing_confirmation_required = !fresh_identity;
            state
        }
        Err(_message) => {
            let mut state = State::new(own.clone());
            state.sharing_confirmation_required = true;
            state.problems.push(route_control::Problem::new(
                "saved_state",
                "Saved settings could not be read; sound stays on the original output. Choose this app's outputs again.",
                None,
                None,
            ));
            state
        }
    };
    let mut own = own;
    if startup_problem.is_some() {
        // An unavailable discovery service is not an identity change. Keep
        // saved routes and wake targets, all disconnected, until verification.
        own.id = state.this_machine_id.clone();
        if let Some(old) = state.machines.iter().find(|m| m.is_self) {
            own.user_id = old.user_id.clone();
            own.mac_address = old.mac_address.clone();
        }
        machines = state
            .machines
            .iter()
            .filter(|m| !m.is_self)
            .cloned()
            .map(|mut m| {
                m.online = false;
                m.connected = false;
                m
            })
            .collect();
        machines.push(own.clone());
    }
    state.adopt_identity(&own.id);
    storage::begin_session(&directory)?;
    // Persist MAC and last-known output inventory, never persist trust or connectivity.
    for machine in &mut machines {
        if machine.mac_address.is_none() {
            machine.mac_address = state
                .machines
                .iter()
                .find(|old| old.id == machine.id)
                .and_then(|m| m.mac_address.clone());
        }
    }
    state.machines = machines;
    // Peer app/route claims are stale until their owner reconnects.
    state.apps.retain(|a| a.machine_id == own.id);
    state.routes.retain(|r| r.source_machine_id == own.id);
    state.rules.feedback_guard = true;
    state.rules.ducking = false;
    state.rules.follow_me = false;
    let audibility = audibility(&options);
    if options.contains_key("--verify") && audibility != audio_types::Audibility::DigitalSilence {
        return Err("Verification requires digital silence.".into());
    }
    let fake_engine = options.get("--engine").is_some_and(|e| e == "fake");
    if fake_engine && (!fake || options.get("--backend").is_none_or(|b| b != "null")) {
        return Err("The fake engine requires --fake-peers and --backend null.".into());
    }
    let (backend, engine): (
        std::sync::Arc<dyn audio_types::Backend>,
        Box<dyn route_control::Engine>,
    ) = if fake_engine {
        (
            std::sync::Arc::new(null::NullInventory),
            Box::new(FakeEngine),
        )
    } else {
        let backend = backend::Shared::create(
            options
                .get("--backend")
                .map(String::as_str)
                .unwrap_or("native"),
            options.contains_key("--test-source"),
            audibility,
        )?;
        let low_frames = options
            .get("--verify-low-frames")
            .map(|n| {
                n.parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0 && *n <= 48_000 * 600)
                    .ok_or("Invalid low-level proof frame count.")
            })
            .transpose()?
            .unwrap_or(0);
        if low_frames > 0 && !options.contains_key("--verify") {
            return Err("The low-level capture proof requires --verify.".into());
        }
        let engine = media::RealEngine::with_cable(
            backend.clone(),
            std::net::SocketAddr::new(
                own.address.parse().map_err(|_| "Invalid local address.")?,
                media_port,
            ),
            options.contains_key("--verify"),
            low_frames,
            fake,
            if fake || local_instances {
                None
            } else {
                cable::paired_peer(&directory, media_port)
            },
        )?;
        // Isolated proofs require a working socket before any route opens.
        // Ordinary service startup still recovers occupied ports in the worker.
        if proof_ports.is_some() || local_instances {
            if let Some(problem) = engine.runtime_problem() {
                return Err(format!(
                    "Proof cannot start: {problem}. Choose unused isolated ports."
                ));
            }
        }
        (
            std::sync::Arc::new(backend::Inventory(backend)),
            Box::new(engine),
        )
    };
    if let Some(message) = startup_problem {
        state.problems.push(route_control::Problem::new(
            "tailscale_unavailable",
            route_control::plain_error(&message),
            None,
            None,
        ));
    }
    let mut controller = Controller {
        state,
        backend,
        engine,
    };
    if let Err(error) = controller.inventory() {
        controller.state.problems.push(route_control::Problem::new(
            "audio_inventory",
            route_control::plain_error(&error.message),
            None,
            None,
        ));
    }
    for app in controller
        .state
        .apps
        .clone()
        .iter()
        .filter(|a| a.machine_id == own.id)
    {
        use route_control::audio_types_for_adapter::AppId;
        let result = controller
            .backend
            .set_app_volume(&AppId(app.id.clone()), app.volume)
            .and_then(|_| {
                controller
                    .backend
                    .set_app_muted(&AppId(app.id.clone()), app.muted)
            });
        if let Err(error) = result {
            controller.state.problems.push(route_control::Problem::new(
                "backend_notice",
                format!(
                    "{}: {}",
                    app.name,
                    route_control::plain_error(&error.to_string())
                ),
                None,
                None,
            ));
        }
    }
    let _ = controller.reconcile();
    if let Err(message) = storage::save(&directory, &controller.state) {
        controller.state.problems.push(route_control::Problem::new(
            "storage_error",
            route_control::plain_error(&message),
            None,
            None,
        ));
    }
    let service = Service::new(controller, directory, token, fake);
    if !fake && !local_instances && (media_port == 47311 || offline_test.is_some()) {
        let port = if offline_test.is_some() { 58717 } else { 47317 };
        let interface = offline_test
            .filter(|v| v.as_str() != "auto")
            .cloned()
            .unwrap_or_default();
        let nearby = service.controller.lock().await.engine.nearby();
        if let Some(media) = nearby {
            route_control::nearby::start(service.clone(), media, interface, port).await;
        }
    }
    let _ = service.test_instrument.set(serde_json::json!({
        "digital_silence": audibility == audio_types::Audibility::DigitalSilence,
        "test_source": options.contains_key("--test-source"),
        "verify": options.contains_key("--verify"),
        "native_backend": options.get("--backend").is_none_or(|s| s == "native"),
        "real_engine": !fake_engine,
        "api_port": api_port,
        "media_port": media_port,
        "control_port": control_port
    }));
    if let Some(id) = instance_node_id {
        let _ = service.instance_node_id.set(id);
    }
    if offline_test.is_none() {
        peer::start_with_listener(
            service.clone(),
            own.address.parse().map_err(|_| "Invalid local address.")?,
            control_port,
            !options.contains_key("--dial-only"),
        )
        .await?;
    }
    if let Some(path) = options.get("--test-events").cloned() {
        let service = service.clone();
        tokio::spawn(async move {
            let mut serial = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let event = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                let Some(event) = event else {
                    continue;
                };
                let Some(next) = event["serial"].as_u64() else {
                    continue;
                };
                if next == serial {
                    continue;
                }
                serial = next;
                if let Some(power) = event["power"].as_str() {
                    service.power(power == "sleep").await;
                }
                if let Some(stall) = event["send_stall_ms"].as_u64().filter(|ms| *ms <= 30_000) {
                    let _ = service
                        .update(|c| {
                            c.engine.inject_send_stall(Duration::from_millis(stall));
                            Ok(())
                        })
                        .await;
                }
                if event["media_fault"].as_bool() == Some(true) {
                    let _ = service
                        .update(|c| {
                            c.engine.backend_failed();
                            Ok(())
                        })
                        .await;
                }
                if let Some(discovered) = event.get("discovery") {
                    if let Ok(machines) = serde_json::from_value::<Vec<Machine>>(discovered.clone())
                    {
                        // Test events cannot introduce a non-loopback/non-tailnet socket.
                        if machines.iter().all(|m| {
                            m.address.parse::<IpAddr>().is_ok_and(|ip| {
                                discovery::is_tailnet(ip) || service.fake && ip.is_loopback()
                            })
                        }) {
                            service.discovery_result(Ok(machines), Duration::ZERO).await;
                        }
                    }
                }
            }
        });
    }
    let recheck = std::sync::Arc::new(tokio::sync::Notify::new());
    power::start(service.clone(), recheck.clone());
    if !fake && !local_instances && offline_test.is_none() {
        let service = service.clone();
        tokio::spawn(async move {
            let mut last_verified = tokio::time::Instant::now();
            loop {
                tokio::select! { _ = tokio::time::sleep(Duration::from_secs(5)) => (), _ = recheck.notified() => () }
                match tokio::time::timeout(Duration::from_secs(8), discovery::discover_report())
                    .await
                {
                    Ok(Ok(mut report)) => {
                        apply_proof_ports(&mut report.machines, proof_ports);
                        last_verified = tokio::time::Instant::now();
                        service
                            .discovery_result(Ok(report.machines), Duration::ZERO)
                            .await;
                        let _ = service
                            .update(|c| {
                                c.state.problems.retain(|p| p.code != "peer_authorisation");
                                c.state.problems.extend(report.problems);
                                Ok(())
                            })
                            .await;
                    }
                    Ok(Err(error)) => {
                        if let Some(known) = &error.known_peers {
                            let _ = service
                                .update(|c| {
                                    for machine in
                                        c.state.machines.iter_mut().filter(|m| !m.is_self)
                                    {
                                        if route_control::nearby::is_peer(&machine.id) {
                                            continue;
                                        }
                                        if !known.contains(&machine.id)
                                            || error.refused_peers.contains(&machine.id)
                                        {
                                            machine.online = false;
                                            machine.connected = false;
                                        }
                                    }
                                    c.reconcile()
                                })
                                .await;
                        }
                        let age = if error.revoked {
                            Duration::from_secs(60)
                        } else {
                            last_verified.elapsed()
                        };
                        service.discovery_result(Err(error.message), age).await;
                    }
                    Err(_) => {
                        service
                            .discovery_result(
                                Err("Tailscale took too long to verify your computers.".into()),
                                last_verified.elapsed(),
                            )
                            .await
                    }
                }
            }
        });
    }
    let (events, mut backend_events) = tokio::sync::mpsc::unbounded_channel();
    service
        .controller
        .lock()
        .await
        .backend
        .subscribe(Box::new(move |event| {
            let _ = events.send(event);
        }));
    #[cfg(windows)]
    if !fake && !fake_engine && options.get("--backend").is_none_or(|b| b == "native") {
        console::start(service.clone());
    }
    let refresh = service.clone();
    tokio::spawn(async move {
        let mut ticks = 0u64;
        loop {
            let event = tokio::select! {
                event = backend_events.recv() => { match event { Some(event) => Some(event), None => {tokio::time::sleep(Duration::from_millis(100)).await; None} } },
                _ = tokio::time::sleep(Duration::from_millis(100)) => None,
            };
            let _ = refresh
                .update(|c| {
                    // Device inventory is structural; meters/stats stay volatile.
                    if let Some(event) = event {
                        c.backend_event(event)?;
                    }
                    if ticks.is_multiple_of(10) {
                        c.inventory()?;
                    }
                    c.reconcile()
                })
                .await;
            ticks = ticks.wrapping_add(1);
        }
    });
    eprintln!(
        "audio-routed: local API 127.0.0.1:{api_port}; {} engine; output mode {:?}",
        if fake_engine { "fake" } else { "real" },
        audibility
    );
    let result = tokio::select! {
        result = api::serve_listener(service.clone(), api_listener) => result,
        result = shutdown_signal() => result,
    };
    service.shutdown().await?;
    result
}
async fn shutdown_signal() -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut close = tokio::signal::windows::ctrl_close().map_err(|e| e.to_string())?;
        let mut logoff = tokio::signal::windows::ctrl_logoff().map_err(|e| e.to_string())?;
        let mut shutdown = tokio::signal::windows::ctrl_shutdown().map_err(|e| e.to_string())?;
        let mut ctrl_break = tokio::signal::windows::ctrl_break().map_err(|e| e.to_string())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.map_err(|e| e.to_string()),
            _ = close.recv() => Ok(()), _ = logoff.recv() => Ok(()),
            _ = shutdown.recv() => Ok(()), _ = ctrl_break.recv() => Ok(()),
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        let mut hangup = signal(SignalKind::hangup()).map_err(|e| e.to_string())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.map_err(|e| e.to_string()),
            _ = term.recv() => Ok(()), _ = hangup.recv() => Ok(()),
        }
    }
}

fn audibility(options: &BTreeMap<String, String>) -> audio_types::Audibility {
    if options.contains_key("--audible") {
        audio_types::Audibility::Audible
    } else {
        audio_types::Audibility::DigitalSilence
    }
}

// Cross-machine proof instances retain verified Tailscale identities and
// authorization, but advertise a separate common pair of TCP/UDP ports.
fn proof_peer_ports(
    options: &BTreeMap<String, String>,
    own: [u16; 3],
) -> Result<Option<(u16, u16)>, String> {
    let Some(value) = options.get("--proof-peer-ports") else {
        return Ok(None);
    };
    if !options.contains_key("--test-source")
        || !options.contains_key("--verify")
        || audibility(options) != audio_types::Audibility::DigitalSilence
    {
        return Err("Proof peer ports require a silent --test-source --verify instance.".into());
    }
    let values: Vec<_> = value
        .split(':')
        .filter_map(|p| p.parse::<u16>().ok().filter(|p| *p > 0))
        .collect();
    if values.len() != 2
        || value.split(':').count() != 2
        || values[0] != own[1]
        || values[1] != own[2]
        || own
            .iter()
            .chain(values.iter())
            .any(|p| (47310..=47312).contains(p))
    {
        return Err("Use matching isolated --control-port/--media-port and --proof-peer-ports TCP:UDP; production ports are reserved.".into());
    }
    Ok(Some((values[0], values[1])))
}
fn apply_proof_ports(machines: &mut [Machine], ports: Option<(u16, u16)>) {
    if let Some((control, media)) = ports {
        for machine in machines {
            machine.control_port = control;
            machine.media_port = media;
        }
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;
    #[test]
    fn isolated_proof_ports_require_silence_and_never_use_production_ports() {
        let mut options = BTreeMap::from([
            ("--proof-peer-ports".into(), "58410:58411".into()),
            ("--test-source".into(), String::new()),
            ("--verify".into(), String::new()),
        ]);
        assert_eq!(
            proof_peer_ports(&options, [58412, 58410, 58411]).unwrap(),
            Some((58410, 58411))
        );
        assert!(proof_peer_ports(&options, [47312, 58410, 58411]).is_err());
        assert!(proof_peer_ports(&options, [58412, 58410, 58413]).is_err());
        options.remove("--verify");
        assert!(proof_peer_ports(&options, [58412, 58410, 58411]).is_err());
    }
    #[test]
    fn outputs_default_to_digital_silence_and_scripts_cannot_opt_in() {
        assert_eq!(
            audibility(&BTreeMap::new()),
            audio_types::Audibility::DigitalSilence
        );
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let flag = ["--", "audible"].concat();
        fn scan(path: &std::path::Path, flag: &str) {
            for entry in std::fs::read_dir(path).unwrap().flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if !["node_modules", "target", "bundle", "snapshots", ".git"]
                        .contains(&entry.file_name().to_string_lossy().as_ref())
                    {
                        scan(&p, flag);
                    }
                } else {
                    let extension = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    let script =
                        ["ps1", "sh", "cmd", "bat", "py", "mjs", "js"].contains(&extension);
                    let test_file = p.components().any(|c| {
                        c.as_os_str()
                            .to_string_lossy()
                            .eq_ignore_ascii_case("tests")
                    }) || p.file_name().is_some_and(|n| n == "tests.rs");
                    let inline_test = text.find("#[cfg(test)]").map(|start| &text[start..]);
                    assert!(
                        !(script || test_file) || !text.contains(flag),
                        "Scripts and tests must stay silent: {}",
                        p.display()
                    );
                    assert!(
                        !inline_test.is_some_and(|body| body.contains(flag)),
                        "Inline tests must stay silent: {}",
                        p.display()
                    );
                }
            }
        }
        for directory in ["ops", "apps", "crates"] {
            scan(&root.join(directory), &flag);
        }
    }
}
