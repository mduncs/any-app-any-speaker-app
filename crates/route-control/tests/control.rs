use route_control::{audio_types_for_adapter::*, discovery, peer, storage, *};
use serde_json::json;
use std::sync::{Arc, Mutex};

struct PermissionProbe {
    entered: std::sync::atomic::AtomicBool,
    granted: std::sync::atomic::AtomicBool,
}
struct Inventory(Arc<Mutex<bool>>, Option<Arc<PermissionProbe>>);
impl Backend for Inventory {
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        Ok(if *self.0.lock().unwrap() {
            vec![
                AppInfo {
                    id: AppId("music".into()),
                    display_name: "Music".into(),
                    pids: vec![],
                    is_playing: true,
                },
                AppInfo {
                    id: AppId(format!("pid:{}", std::process::id())),
                    display_name: "Daemon under a different name".into(),
                    pids: vec![std::process::id()],
                    is_playing: true,
                },
            ]
        } else {
            vec![]
        })
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        Ok(vec![OutputInfo {
            id: OutputId("default".into()),
            display_name: "Silent output".into(),
            is_default: true,
            is_virtual: true,
            sample_rate: 48000,
            channels: 2,
        }])
    }
    fn capture_permission(&self) -> Permission {
        if self
            .1
            .as_ref()
            .is_some_and(|p| !p.granted.load(std::sync::atomic::Ordering::Acquire))
        {
            Permission::Missing("Allow system audio recording.".into())
        } else {
            Permission::NotNeeded
        }
    }
    fn request_capture_permission(&self) -> Permission {
        if let Some(probe) = &self.1 {
            probe
                .entered
                .store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(std::time::Duration::from_millis(400));
            probe
                .granted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        self.capture_permission()
    }
    fn capture(
        &self,
        _: &CaptureTarget,
        _: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        panic!("control tests must never capture")
    }
    fn open_output(
        &self,
        _: &OutputId,
        _: Format,
        _: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        panic!("control tests must never open an output")
    }
    fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
        Ok(())
    }
    fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
}
fn machine(id: &str, is_self: bool) -> Machine {
    Machine {
        media_available: None,
        console_locked: false,
        network: None,
        id: id.into(),
        name: id.into(),
        platform: "test".into(),
        address: "100.64.0.1".into(),
        online: true,
        enabled: true,
        connected: true,
        is_self,
        user_id: "123".into(),
        mac_address: None,
        link: "tailnet".into(),
        control_port: 47310,
        media_port: 47311,
    }
}
fn controller() -> (Controller, Arc<Mutex<bool>>) {
    let present = Arc::new(Mutex::new(true));
    let mut c = Controller {
        state: State::new(machine("a", true)),
        backend: Arc::new(Inventory(present.clone(), None)),
        engine: Box::new(FakeEngine),
    };
    c.inventory().unwrap();
    c.state.machines.push(machine("b", false));
    let mut output = c.state.outputs[0].clone();
    output.machine_id = "b".into();
    c.state.outputs.push(output);
    (c, present)
}
fn mutate(c: &mut Controller, path: &str, body: serde_json::Value) -> Result<(), ControlError> {
    c.mutate(&Mutation {
        path: path.into(),
        body,
    })
}
fn route(c: &mut Controller) {
    mutate(
        c,
        "route",
        json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"}),
    )
    .unwrap();
}

#[test]
fn input_session_is_local_explicit_pinned_and_never_resumed() {
    let (mut c, _) = controller();
    c.backend = Arc::new(backend_null::NullBackend::default());
    c.inventory().unwrap();
    let id = c.state.inputs[0].id.clone();
    assert!(is_input(&id) && !id.contains("null:input"));
    assert!(!c.state.apps.iter().any(|a| a.id == id));
    assert!(c.state.for_peer().inputs.is_empty());
    let send = json!({"action":"send","machine_id":"a","input_id":id,
        "destination_machine_id":"b","output_id":"default"});
    assert!(
        mutate(&mut c, "input", send.clone()).is_err(),
        "old peer has no input guard"
    );
    c.state.input_receivers.insert("b".into());
    assert!(c
        .mutate_peer(&Mutation {
            path: "input".into(),
            body: send.clone()
        })
        .is_err());
    assert!(mutate(
        &mut c,
        "route",
        json!({"machine_id":"a", "app_id":id,"destination_machine_id":"b"})
    )
    .is_err());
    let mut local = send.clone();
    local["destination_machine_id"] = "a".into();
    local["output_id"] = "null:timer".into();
    assert!(mutate(&mut c, "input", local).is_err());
    mutate(&mut c, "input", send.clone()).unwrap();
    assert_eq!(c.state.routes[0].profile, Profile::Live);
    assert!(!c.state.routes[0].follow_default_output);
    assert_eq!(c.state.for_peer().inputs.len(), 1);
    assert!(!storage::durable(&c.state).to_string().contains(&id));
    assert!(
        mutate(&mut c, "input", send.clone()).is_err(),
        "one destination at a time"
    );
    c.state
        .outputs
        .iter_mut()
        .find(|o| o.machine_id == "b")
        .unwrap()
        .id = "other".into();
    c.reconcile().unwrap();
    assert!(
        c.state.routes.is_empty(),
        "do not switch to another speaker"
    );
    c.state
        .outputs
        .iter_mut()
        .find(|o| o.machine_id == "b")
        .unwrap()
        .id = "default".into();
    c.reconcile().unwrap();
    assert!(
        c.state.routes.is_empty(),
        "reconnecting never reopens the input"
    );
    mutate(&mut c, "input", send.clone()).unwrap();
    c.power("a", true).unwrap();
    c.power("a", false).unwrap();
    assert!(c.state.routes.is_empty(), "waking never reopens the input");
    mutate(&mut c, "input", send).unwrap();
    mutate(
        &mut c,
        "input",
        json!({"action":"stop","machine_id":"a","input_id":id}),
    )
    .unwrap();
    assert!(c.state.routes.is_empty());
    assert!(c.state.for_peer().inputs.is_empty());
}

#[tokio::test]
async fn levels_exposes_activity_and_retry_countdown_without_structural_events() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut c, _) = controller();
    assert_eq!(c.state.apps.len(), 1, "daemon executable never enters apps");
    route(&mut c);
    assert!(serde_json::to_value(&c.state.routes[0]).unwrap()["retry_after_ms"].is_null());
    c.state.machines[1].connected = false;
    c.state.apps[0].is_playing = false;
    c.reconcile().unwrap();
    let directory = test_dir("levels-contract");
    let token = storage::token(&directory).unwrap();
    let service = api::Service::new(c, directory, token.clone(), true);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = api::router(service.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let revision = service.snapshot().await.revision;
    let changes = service.changes.subscribe();
    let mut previous = 5_001;
    for playing in [false, true] {
        service
            .update(|c| {
                c.state.apps[0].is_playing = playing;
                Ok(())
            })
            .await
            .unwrap();
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        socket.write_all(format!("GET /v1/levels HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        let body: serde_json::Value =
            serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["apps"][0]["is_playing"], playing);
        let remaining = body["routes"][0]["retry_after_ms"].as_u64().unwrap();
        assert!(remaining > 0 && remaining <= 5_000 && remaining <= previous);
        previous = remaining;
    }
    assert_eq!(revision, service.snapshot().await.revision);
    assert!(!changes.has_changed().unwrap());
    server.abort();
}

#[test]
fn retry_countdown_survives_peer_serialization_and_expires_monotonically() {
    let (mut source, _) = controller();
    route(&mut source);
    source.state.machines[1].connected = false;
    source.reconcile().unwrap();
    let mut wire = serde_json::to_value(source.state.for_peer()).unwrap();
    let remaining = wire["routes"][0]["retry_after_ms"].as_u64().unwrap();
    assert!(remaining > 0 && remaining <= 5_000);
    assert!(!storage::durable(&source.state)
        .to_string()
        .contains("retry_after_ms"));

    // Reframe as the remote source in this observer's two-machine fixture.
    wire["this_machine_id"] = "b".into();
    wire["routes"][0]["source_machine_id"] = "b".into();
    wire["routes"][0]["destination_machine_id"] = "a".into();
    let incoming: State = serde_json::from_value(wire.clone()).unwrap();
    let (mut observer, _) = controller();
    observer.merge_peer("b", &incoming).unwrap();
    let observed = observer.state.routes[0].retry_after_ms.unwrap();
    assert!(observed > 0 && observed <= remaining);

    wire["routes"][0]["retry_after_ms"] = 1.into();
    observer
        .merge_peer("b", &serde_json::from_value(wire.clone()).unwrap())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    observer.reconcile().unwrap();
    assert_eq!(observer.state.routes[0].retry_after_ms, None);

    wire["routes"][0]
        .as_object_mut()
        .unwrap()
        .remove("retry_after_ms");
    observer
        .merge_peer("b", &serde_json::from_value(wire).unwrap())
        .unwrap();
    assert_eq!(
        observer.state.routes[0].retry_after_ms, None,
        "older peers report no countdown"
    );
}

#[test]
fn private_feedback_and_volume_are_guarded() {
    let (mut c, _) = controller();
    route(&mut c);
    route(&mut c);
    assert_eq!(c.state.routes.len(), 1, "route creation is idempotent");
    mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","private":true}),
    )
    .unwrap();
    assert!(c.state.routes.is_empty());
    assert!(mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"})
    )
    .unwrap_err()
    .message
    .contains("private"));
    assert!(mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","volume":1.1})
    )
    .is_err());
    assert_eq!(c.state.apps[0].volume, 1.);
    assert!(mutate(&mut c, "rules", json!({"feedback_guard":false}))
        .unwrap_err()
        .message
        .contains("always on"));
    assert!(mutate(&mut c, "rules", json!({"ducking":true})).is_err());
    mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","private":false}),
    )
    .unwrap();
    route(&mut c);
    let mut reversed = c.state.routes[0].clone();
    reversed.id = "reverse".into();
    reversed.source_machine_id = "b".into();
    reversed.destination_machine_id = "a".into();
    c.state.routes = vec![reversed];
    mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"}),
    )
    .unwrap();
    assert_eq!(
        c.state.routes.len(),
        2,
        "opposite app directions are allowed"
    );
}
#[test]
fn advertised_media_and_console_health_recover_without_losing_control() {
    let (mut c, _) = controller();
    route(&mut c);
    let mut remote = State::new(machine("b", true));
    remote.outputs.push(c.state.outputs[1].clone());
    remote.machines[0].media_available = Some(false);
    let frame = serde_json::to_vec(&remote.for_peer()).unwrap();
    c.merge_peer("b", &serde_json::from_slice(&frame).unwrap())
        .unwrap();
    assert!(c.state.machines[1].connected);
    assert_eq!(c.state.routes[0].state, "fallback");
    assert_eq!(c.state.routes[0].effective_machine_id, "a");
    assert!(c
        .state
        .problems
        .iter()
        .any(|p| p.code == "media_unavailable" && p.machine_id.as_deref() == Some("b")));
    assert!(c.state.routes[0]
        .problems
        .iter()
        .any(|p| p.code == "route_media_unavailable"));
    remote.machines[0].media_available = Some(true);
    remote.machines[0].console_locked = true;
    c.merge_peer("b", &remote.for_peer()).unwrap();
    assert_eq!(c.state.routes[0].state, "active");
    assert!(!c
        .state
        .problems
        .iter()
        .any(|p| p.code == "media_unavailable"));
    assert!(c.state.routes[0]
        .problems
        .iter()
        .any(|p| p.code == "console_locked"));
    // Legacy senders omit both fields. A prior warning cannot stick.
    let mut legacy = serde_json::to_value(remote.for_peer()).unwrap();
    let advertised = legacy["machines"][0].as_object_mut().unwrap();
    advertised.remove("console_locked");
    advertised.remove("media_available");
    c.merge_peer("b", &serde_json::from_value(legacy).unwrap())
        .unwrap();
    assert_eq!(c.state.routes[0].state, "active");
    assert!(!c.state.problems.iter().any(|p| p.code == "console_locked"));
}
#[test]
fn peer_loss_falls_home_recovers_and_respects_switches() {
    let (mut c, _) = controller();
    route(&mut c);
    assert_eq!(c.state.routes[0].state, "active");
    c.state.machines[1].connected = false;
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].state, "fallback");
    assert_eq!(c.state.routes[0].effective_machine_id, "a");
    assert_eq!(c.state.routes[0].stats.fallback_gap_ms, Some(0.));
    assert!(c
        .state
        .problems
        .iter()
        .any(|p| p.message.contains("playing on the original output")));
    mutate(&mut c, "rules", json!({"fallback_home":false})).unwrap();
    assert_eq!(c.state.routes[0].state, "unavailable");
    assert!(c.state.routes[0].effective_machine_id.is_empty());
    c.state.machines[1].connected = true;
    c.reconcile().unwrap();
    assert_eq!(
        c.state.routes[0].state, "unavailable",
        "a quick reconnect must not remute the app immediately"
    );
    std::thread::sleep(std::time::Duration::from_millis(5010));
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].state, "active");
    c.state.machines[1].enabled = false;
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].state, "unavailable");
    c.state.machines[1].enabled = true;
    mutate(&mut c, "settings", json!({"enabled":false})).unwrap();
    assert_eq!(c.state.routes[0].state, "paused");
    assert_eq!(c.state.routes[0].effective_machine_id, "a");
}
#[test]
fn preferences_survive_app_exit_and_persisted_restart() {
    let (mut c, present) = controller();
    assert_eq!(category_profile("game"), Profile::Live);
    assert_eq!(category_profile("browser"), Profile::Watch);
    assert_eq!(category_profile("unknown"), Profile::Listen);
    mutate(&mut c, "app", json!({"machine_id":"a","app_id":"music","volume":0.37,"muted":true,"profile":"watch","private":true})).unwrap();
    *present.lock().unwrap() = false;
    c.inventory().unwrap();
    assert!(c.state.apps.is_empty());
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("control-state-{}", storage::random_hex().unwrap()));
    let token = storage::token(&dir).unwrap();
    assert_eq!(storage::token(&dir).unwrap(), token);
    let held = storage::lock(&dir).unwrap();
    assert!(storage::lock(&dir).is_err());
    drop(held);
    storage::lock(&dir).unwrap();
    storage::save(&dir, &c.state).unwrap();
    storage::save(&dir, &c.state).unwrap();
    c.state = storage::load(&dir).unwrap().unwrap();
    *present.lock().unwrap() = true;
    c.inventory().unwrap();
    let app = &c.state.apps[0];
    assert_eq!(app.profile, Profile::Watch);
    assert_eq!(app.volume, 0.37);
    assert!(app.muted && app.private);
    std::fs::write(dir.join("state.json"), b"broken").unwrap();
    assert!(storage::load(&dir).is_err());
}
#[test]
fn actual_tailscale_schema_rejects_other_users_and_address_spoofing() {
    let status = json!({"BackendState":"Running","Self":{"ID":"self","HostName":"PC","OS":"windows","UserID":1000000000000001u64,"TailscaleIPs":["100.64.1.1"]},"Peer":{
        "same":{"ID":"same","UserID":1000000000000001u64,"TailscaleIPs":["100.64.1.3"],"Online":true},
        "other":{"ID":"other","UserID":999,"TailscaleIPs":["100.64.0.9"]},
        "lan":{"ID":"lan","UserID":1000000000000001u64,"TailscaleIPs":["192.168.1.1"]}}});
    let machines = discovery::parse_status(&status.to_string()).unwrap();
    assert_eq!(machines.len(), 2);
    // Captured PC schema: normal peer responses omit MachineAuthorized.
    let whois = json!({"Node":{"StableID":"same","User":1000000000000001u64,"Addresses":["100.64.1.3/32"]},"UserProfile":{"ID":1000000000000001u64}}).to_string();
    discovery::verify_whois(
        &whois,
        &machines[0].user_id,
        "same",
        "100.64.1.3".parse().unwrap(),
    )
    .unwrap();
    assert!(
        discovery::verify_whois(&whois, "999", "same", "100.64.1.3".parse().unwrap()).is_err()
    );
    assert!(discovery::verify_whois(
        &whois,
        &machines[0].user_id,
        "same",
        "100.83.66.128".parse().unwrap()
    )
    .is_err());
    let mut unauthorized: serde_json::Value = serde_json::from_str(&whois).unwrap();
    unauthorized["Node"]["MachineAuthorized"] = false.into();
    assert!(discovery::verify_whois(
        &unauthorized.to_string(),
        &machines[0].user_id,
        "same",
        "100.64.1.3".parse().unwrap()
    )
    .is_err());
    let packet = peer::magic_packet("00:11:22:33:44:55").unwrap();
    assert_eq!(&packet[..6], &[255; 6]);
    assert_eq!(&packet[96..], &[0, 17, 34, 51, 68, 85]);
    assert!(peer::parse_mac("00:11:22").is_err());
}
#[test]
fn inspector_explains_busy_network_without_inventing_measurements() {
    let (mut c, _) = controller();
    route(&mut c);
    let route = &mut c.state.routes[0];
    route.profile = Profile::Live;
    route.stats = Stats {
        delay_ms: Some(40.),
        dropouts: Some(2),
        resampling: Some(true),
        forced_corrections: Some(1),
        ..Stats::default()
    };
    let problems = stats_problems(route);
    assert_eq!(problems.len(), 3);
    assert!(!problems.iter().any(|p| p.code == "delay_ceiling"));
    route.stats.engine = serde_json::json!({"gap_recent":false});
    assert!(!stats_problems(route).iter().any(|p| p.code == "dropouts"));
    assert_eq!(route.stats.dropouts, Some(2));
    route.stats.engine = serde_json::json!({"gap_recent":true});
    assert!(stats_problems(route).iter().any(|p| p.code == "dropouts"));
    assert_eq!(route.stats.delay_ms, Some(40.));
    route.profile = Profile::Watch;
    route.stats.delay_ms = Some(110.);
    assert!(stats_problems(route).iter().any(|p| p.message.contains("needs 110 ms")));
    assert_eq!(
        serde_json::to_value(&route.stats).unwrap()["network_ms"],
        serde_json::Value::Null
    );
}

struct RecordingEngine(Arc<Mutex<Vec<String>>>);
impl Engine for RecordingEngine {
    fn would_feedback(&self, _: &App, output: &route_control::Output) -> bool {
        output.id == "capture-input"
    }
    fn start(&mut self, route: &Route, _: &Machine) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("start:{}", route.id));
        Ok(())
    }
    fn receive(&mut self, route: &Route, _: &Machine) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("receive:{}", route.id));
        Ok(())
    }
    fn stop(&mut self, route: &Route) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("stop:{}", route.id));
        Ok(())
    }
    fn fallback(&mut self, _: &Route) -> Result<(), String> {
        Ok(())
    }
    fn mix(&mut self, _: &App) -> Result<(), String> {
        Ok(())
    }
    fn stats(&self, route: &Route) -> Stats {
        FakeEngine.stats(route)
    }
}
#[test]
fn receiver_problems_stay_bounded_across_runtime_refreshes() {
    struct Slow;
    impl Engine for Slow {
        fn start(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn receive(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn fallback(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn mix(&mut self, _: &App) -> Result<(), String> {
            Ok(())
        }
        fn stats(&self, route: &Route) -> Stats {
            Stats {
                delay_ms: Some(900.),
                ..FakeEngine.stats(route)
            }
        }
    }
    let (mut c, _) = controller();
    route(&mut c);
    let mut incoming = c.state.clone();
    incoming.this_machine_id = "b".into();
    incoming.routes[0].source_machine_id = "b".into();
    incoming.routes[0].destination_machine_id = "a".into();
    c.state.routes.clear();
    c.engine = Box::new(Slow);
    c.merge_peer("b", &incoming).unwrap();
    for _ in 0..150 {
        c.reconcile().unwrap();
    }
    assert_eq!(
        c.state.routes[0].problems.len(),
        1,
        "runtime updates must replace, not append peer problems"
    );
    validate_peer(&c.state, "a").unwrap();
}
#[test]
fn incoming_routes_notify_receiver_and_inventory_order_is_stable() {
    let (mut c, _) = controller();
    route(&mut c);
    let mut incoming = c.state.clone();
    incoming.this_machine_id = "b".into();
    incoming.routes[0].source_machine_id = "b".into();
    incoming.routes[0].destination_machine_id = "a".into();
    incoming.routes[0].effective_machine_id = "a".into();
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    c.state.routes.clear();
    c.merge_peer("b", &incoming).unwrap();
    assert!(calls
        .lock()
        .unwrap()
        .iter()
        .any(|s| s.starts_with("receive:")));
    let before = c.state.clone();
    c.inventory().unwrap();
    assert_eq!(
        c.state, before,
        "inventory refresh must not churn snapshot order"
    );
    incoming.routes.clear();
    c.merge_peer("b", &incoming).unwrap();
    assert!(calls.lock().unwrap().iter().any(|s| s.starts_with("stop:")));
}

#[tokio::test]
async fn failed_persistence_keeps_runtime_truth_and_going_home_works() {
    let (mut c, _) = controller();
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "control-rollback-{}",
            storage::random_hex().unwrap()
        ));
    let token = storage::token(&dir).unwrap();
    // A directory at the destination forces atomic save to fail, without
    // depending on administrator privileges or OS-specific read-only behavior.
    std::fs::create_dir(dir.join("state.json")).unwrap();
    let service = route_control::api::Service::new(c, dir, token, true);
    service
        .mutate(Mutation {
            path: "route".into(),
            body: json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"}),
        })
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    service.flush().await;
    assert_eq!(service.snapshot().await.routes.len(), 1);
    assert!(service
        .snapshot()
        .await
        .problems
        .iter()
        .any(|p| p.code == "storage_error"));
    service
        .mutate(Mutation {
            path: "unroute".into(),
            body: json!({"machine_id":"a","app_id":"music"}),
        })
        .await
        .unwrap();
    assert!(service.snapshot().await.routes.is_empty());
    assert!(calls.lock().unwrap().iter().any(|s| s.starts_with("stop:")));
}

fn test_dir(label: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("{label}-{}", storage::random_hex().unwrap()));
    storage::secure_dir(&dir).unwrap();
    dir
}

async fn local_request(port: u16, token: &str, method: &str, action: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    socket.write_all(format!("{method} /v1/{action} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn local_permission_does_not_hold_controller_and_shutdown_restores_once() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (mut c, present) = controller();
    let probe = Arc::new(PermissionProbe {
        entered: AtomicBool::new(false),
        granted: AtomicBool::new(false),
    });
    c.backend = Arc::new(Inventory(present, Some(probe.clone())));
    c.inventory().unwrap();
    route(&mut c);
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    let directory = test_dir("local-lifecycle");
    let token = storage::token(&directory).unwrap();
    let service = api::Service::new(c, directory.clone(), token.clone(), true);
    let listener = api::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_service = service.clone();
    let server =
        tokio::spawn(async move { api::serve_listener(server_service, listener).await.unwrap() });
    assert!(local_request(port, &token, "GET", "state")
        .await
        .contains("capture_permission"));
    assert!(local_request(port, "wrong", "POST", "permission")
        .await
        .starts_with("HTTP/1.1 401"));
    assert!(!probe.entered.load(Ordering::Acquire));
    for action in ["permission", "shutdown"] {
        assert!(service
            .mutate(Mutation {
                path: action.into(),
                body: json!({"machine_id":"b"})
            })
            .await
            .is_err());
        assert!(service
            .controller
            .lock()
            .await
            .mutate_peer(&Mutation {
                path: action.into(),
                body: json!({"machine_id":"a"})
            })
            .is_err());
    }
    let request_token = token.clone();
    let requesting =
        tokio::spawn(
            async move { local_request(port, &request_token, "POST", "permission").await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !probe.entered.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        service.controller.try_lock().is_ok(),
        "permission prompt holds the controller"
    );
    let state = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        local_request(port, &token, "GET", "state"),
    )
    .await
    .unwrap();
    assert!(state.starts_with("HTTP/1.1 200"));
    let granted = requesting.await.unwrap();
    assert!(granted.starts_with("HTTP/1.1 200"));
    assert!(!granted.contains("capture_permission"));
    // An open event stream must also finish so graceful shutdown can exit.
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut events = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    events.write_all(format!("GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n").as_bytes()).await.unwrap();
    let mut events = tokio::io::BufReader::new(events);
    let mut line = String::new();
    loop {
        line.clear();
        events.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
    }
    let stopped = local_request(port, &token, "POST", "shutdown").await;
    assert!(stopped.starts_with("HTTP/1.1 200"));
    tokio::time::timeout(std::time::Duration::from_secs(1), server)
        .await
        .unwrap()
        .unwrap();
    assert!(calls
        .lock()
        .unwrap()
        .iter()
        .any(|call| call.starts_with("stop:")));
    let saved = std::fs::read(directory.join("state.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["settings"]["enabled"],
        true
    );
    service.shutdown().await.unwrap();
    assert_eq!(std::fs::read(directory.join("state.json")).unwrap(), saved);
    assert!(
        api::bind(port).await.is_ok(),
        "shutdown did not release the API port"
    );
}

#[tokio::test]
async fn occupied_api_port_reports_how_to_start() {
    let listener = api::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let message = api::bind(port).await.unwrap_err();
    assert!(message.contains("already in use"));
    assert!(message.contains(&port.to_string()));
    assert!(message.contains("proof daemon"));
}

#[test]
fn udp_liveness_keeps_routes_up_after_control_loss_but_not_revocation_or_failure() {
    struct LiveMedia;
    impl MediaLink for LiveMedia {
        fn reports(&self, _: &str) -> Vec<MediaReport> {
            vec![]
        }
        fn accept(&self, _: &str, _: Vec<MediaReport>) {}
        fn peer_alive(&self, _: &str) -> bool {
            true
        }
    }
    struct LiveEngine {
        healthy: bool,
    }
    impl Engine for LiveEngine {
        fn media_link(&self) -> Option<Arc<dyn MediaLink>> {
            Some(Arc::new(LiveMedia))
        }
        fn start(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn receive(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn fallback(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn mix(&mut self, _: &App) -> Result<(), String> {
            Ok(())
        }
        fn stats(&self, _: &Route) -> Stats {
            Stats::default()
        }
        fn media_healthy(&self, _: &Route) -> bool {
            self.healthy
        }
    }
    let (mut c, _) = controller();
    c.engine = Box::new(LiveEngine { healthy: true });
    route(&mut c);
    c.state.machines[1].connected = false;
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].state, "active");
    c.engine = Box::new(LiveEngine { healthy: false });
    c.reconcile().unwrap();
    assert_eq!(
        c.state.routes[0].state, "fallback",
        "explicit receiver failure wins over UDP liveness"
    );
    let (mut c, _) = controller();
    c.engine = Box::new(LiveEngine { healthy: true });
    route(&mut c);
    c.state.machines[1].connected = false;
    c.state.machines[1].online = false;
    c.reconcile().unwrap();
    assert_eq!(
        c.state.routes[0].state, "fallback",
        "UDP cannot bypass discovery revocation"
    );
    assert_eq!(
        category_profile(category_for("com.google.Chrome")),
        Profile::Watch
    );
}
#[test]
fn peers_cannot_change_private_and_stale_routes_never_start() {
    let (mut c, _) = controller();
    route(&mut c);
    let stale = c.state.routes[0].clone();
    mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","private":true}),
    )
    .unwrap();
    for private in [false, true] {
        assert!(c
            .mutate_peer(&Mutation {
                path: "app".into(),
                body: json!({"machine_id":"a","app_id":"music","private":private})
            })
            .unwrap_err()
            .message
            .contains("own computer"));
    }
    c.state.routes.push(stale);
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    for connected in [false, true] {
        c.state.machines[1].connected = connected;
        c.reconcile().unwrap();
    }
    assert!(calls
        .lock()
        .unwrap()
        .iter()
        .all(|s| !s.starts_with("start:")));
    assert_eq!(c.state.routes[0].effective_machine_id, "a");
    let dir = test_dir("private-recovery");
    storage::save(&dir, &c.state).unwrap();
    let recovered = storage::load(&dir).unwrap().unwrap();
    assert!(recovered.routes.is_empty());
}
#[tokio::test]
async fn revoked_peers_stay_revoked_and_grace_holds_only_existing_links() {
    use std::{sync::atomic::Ordering, time::Duration};
    let (mut c, _) = controller();
    route(&mut c);
    c.state.machines[1].media_port = 51234;
    let incoming = {
        let mut s = c.state.clone();
        s.this_machine_id = "b".into();
        s
    };
    let own = c.state.machines[0].clone();
    let peer = c.state.machines[1].clone();
    let dir = test_dir("revocation");
    let token = storage::token(&dir).unwrap();
    let service = route_control::api::Service::new(c, dir, token, true);
    service
        .discovery_result(
            Err("Tailscale could not answer.".into()),
            Duration::from_secs(59),
        )
        .await;
    assert_eq!(service.snapshot().await.routes[0].state, "active");
    assert!(!service.discovery_fresh.load(Ordering::Acquire));
    service
        .discovery_result(
            Err("Tailscale could not answer.".into()),
            Duration::from_secs(60),
        )
        .await;
    assert_eq!(service.snapshot().await.routes[0].state, "fallback");
    assert!(service
        .update(|c| c.merge_peer("b", &incoming))
        .await
        .is_err());
    service
        .discovery_result(Ok(vec![own.clone(), peer.clone()]), Duration::ZERO)
        .await;
    let snapshot = service.snapshot().await;
    assert!(
        !snapshot.machines[1].connected,
        "fresh verification alone cannot authenticate a socket"
    );
    assert_eq!(
        snapshot.machines[1].media_port, 51234,
        "discovery preserves negotiated ports"
    );
    service
        .update(|c| {
            c.state.machines[1].connected = true;
            c.reconcile()
        })
        .await
        .unwrap();
    service
        .discovery_result(Ok(vec![own]), Duration::ZERO)
        .await;
    assert_eq!(service.snapshot().await.routes[0].state, "fallback");
    assert!(
        service
            .update(|c| c.merge_peer("b", &incoming))
            .await
            .is_err(),
        "heartbeat cannot restore revoked access"
    );
    assert!(!service.peer_allowed("b").await);
}
#[tokio::test]
async fn telemetry_does_not_save_or_increment_revision() {
    let (mut c, _) = controller();
    route(&mut c);
    let dir = test_dir("telemetry");
    let token = storage::token(&dir).unwrap();
    let service = route_control::api::Service::new(c, dir.clone(), token, true);
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    service.flush().await;
    let before = std::fs::metadata(dir.join("state.json"))
        .unwrap()
        .modified()
        .unwrap();
    let revision = service.snapshot().await.revision;
    let updates = service.changes.subscribe();
    service
        .update(|c| {
            c.state.apps[0].level_left = 0.5;
            c.state.apps[0].is_playing = false;
            c.state.routes[0].stats.packets_sent = Some(999);
            Ok(())
        })
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    service.flush().await;
    assert_eq!(revision, service.snapshot().await.revision);
    assert!(!updates.has_changed().unwrap());
    assert_eq!(
        service.changes.borrow().routes[0].stats.packets_sent,
        Some(999)
    );
    assert_eq!(
        before,
        std::fs::metadata(dir.join("state.json"))
            .unwrap()
            .modified()
            .unwrap()
    );
    let saved = std::fs::read_to_string(dir.join("state.json")).unwrap();
    for runtime_field in [
        "stats",
        "level_left",
        "level_right",
        "packets_sent",
        "outputs",
    ] {
        assert!(!saved.contains(runtime_field));
    }
}
#[test]
fn peer_floats_are_finite_inventory_is_bounded_and_never_rebroadcast() {
    let (mut c, _) = controller();
    let mut incoming = c.state.clone();
    incoming.this_machine_id = "b".into();
    incoming.apps[0].machine_id = "b".into();
    incoming.apps[0].level_left = f32::INFINITY;
    incoming.apps[0].volume = -1.;
    c.merge_peer("b", &incoming).unwrap();
    let app = c.state.apps.iter().find(|a| a.machine_id == "b").unwrap();
    assert!(app.level_left.is_finite());
    assert_eq!(app.volume, 0.);
    let own = c.state.for_peer();
    assert!(own.apps.iter().all(|a| a.machine_id == "a"));
    assert!(own.outputs.iter().all(|o| o.machine_id == "a"));
    incoming.outputs = vec![incoming.outputs[0].clone(); 129];
    assert!(c.merge_peer("b", &incoming).is_err());
    incoming.outputs.truncate(1);
    incoming.outputs[0].name = "a".repeat(513);
    assert!(c.merge_peer("b", &incoming).is_err());
    let value = json!({"machine_id":"b","id":"app","name":"App","category":"unknown","profile":"listen","volume":1.,"muted":false,"private":false,"is_playing":true,"level_left":1e100,"level_right":0.});
    let mut app: App = serde_json::from_value(value).unwrap();
    assert!(app.level_left.is_infinite());
    app.level_left = route_control::peak(app.level_left);
    assert!(app.level_left.is_finite());
}
#[test]
fn malformed_saved_fields_cannot_prevent_start_or_clear_private() {
    let (mut c, _) = controller();
    route(&mut c);
    let dir = test_dir("bad-fields");
    let saved = json!({"version":1,"state":c.state,"app_preferences":{"music":{"volume":null,"private":null,"profile":"bad","muted":false}}});
    std::fs::write(dir.join("state.json"), saved.to_string()).unwrap();
    c.state = storage::load(&dir).unwrap().unwrap();
    c.state.machines.push(machine("b", false));
    c.inventory().unwrap();
    c.reconcile().unwrap();
    assert!(c.state.apps[0].private);
    assert!(c.state.routes.is_empty());
}
#[test]
fn tagged_nodes_are_refused_both_in_status_and_whois() {
    let mut status = json!({"BackendState":"Running","Self":{"ID":"self","UserID":123,"TailscaleIPs":["100.64.0.1"]},"Peer":{"tagged":{"ID":"tagged","UserID":123,"Tags":["tag:server"],"TailscaleIPs":["100.64.0.2"]}}});
    assert_eq!(
        discovery::parse_status(&status.to_string()).unwrap().len(),
        1
    );
    status["Self"]["Tags"] = json!(["tag:server"]);
    assert!(discovery::parse_status(&status.to_string())
        .unwrap_err()
        .contains("Tagged"));
    let whois = json!({"Node":{"StableID":"tagged","User":123,"Tags":["tag:server"],"Addresses":["100.64.0.2/32"]},"UserProfile":{"ID":123}});
    assert!(discovery::verify_whois(
        &whois.to_string(),
        "123",
        "tagged",
        "100.64.0.2".parse().unwrap()
    )
    .unwrap_err()
    .contains("Tagged"));
}
struct BrokenEngine {
    calls: Arc<Mutex<Vec<String>>>,
}
impl Engine for BrokenEngine {
    fn start(&mut self, r: &Route, _: &Machine) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("start:{}", r.id));
        Err("Start failed".into())
    }
    fn receive(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
        Err("Receive failed".into())
    }
    fn stop(&mut self, r: &Route) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("stop:{}", r.id));
        Err("Stop reported an error after release".into())
    }
    fn fallback(&mut self, r: &Route) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("fallback:{}", r.id));
        Err("Fallback reported an error after release".into())
    }
    fn mix(&mut self, _: &App) -> Result<(), String> {
        Ok(())
    }
    fn stats(&self, _: &Route) -> Stats {
        Stats::default()
    }
    fn media_healthy(&self, _: &Route) -> bool {
        false
    }
}
#[test]
fn engine_errors_do_not_block_other_fallbacks_or_removal_and_silence_triggers_home() {
    let (mut c, _) = controller();
    route(&mut c);
    let mut second = c.state.routes[0].clone();
    second.id = "second".into();
    c.state.routes.push(second);
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(BrokenEngine {
        calls: calls.clone(),
    });
    c.reconcile().unwrap();
    assert!(c.state.routes.iter().all(|r| r.state == "fallback"));
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("stop:"))
            .count(),
        2
    );
    assert!(c.state.problems.iter().any(|p| p.code == "engine_error"));
    mutate(
        &mut c,
        "unroute",
        json!({"machine_id":"a","app_id":"music"}),
    )
    .unwrap();
    assert!(c.state.routes.is_empty());
}
#[test]
fn default_output_changes_follow_and_show_resampling() {
    let (mut c, _) = controller();
    route(&mut c);
    assert!(c.state.routes[0].follow_default_output);
    c.state.outputs[1].id = "new-default".into();
    c.state.outputs[1].sample_rate = 44100;
    c.reconcile().unwrap();
    let route = &c.state.routes[0];
    assert_eq!(route.output_id, "new-default");
    assert_eq!(route.stats.resampling, Some(true));
    assert_eq!(route.stats.bit_exact, Some(false));
}

struct PidInventory {
    available: Arc<Mutex<bool>>,
    id: String,
}
impl Backend for PidInventory {
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        let mut apps = Inventory(self.available.clone(), None).list_apps()?;
        for app in &mut apps {
            app.id = AppId(self.id.clone());
        }
        Ok(apps)
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        Inventory(self.available.clone(), None).list_outputs()
    }
    fn capture_permission(&self) -> Permission {
        Permission::NotNeeded
    }
    fn capture(
        &self,
        _: &CaptureTarget,
        _: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        panic!("silent test")
    }
    fn open_output(
        &self,
        _: &OutputId,
        _: Format,
        _: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        panic!("silent test")
    }
    fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
        Ok(())
    }
    fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
}
#[test]
fn temporary_process_routes_expire_on_exit_or_pid_reuse_and_are_not_saved() {
    let (mut c, present) = controller();
    let id = format!("pid:{}", std::process::id());
    c.backend = Arc::new(PidInventory {
        available: present.clone(),
        id: id.clone(),
    });
    c.inventory().unwrap();
    assert!(c.state.apps[0].temporary);
    mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":id,"destination_machine_id":"b"}),
    )
    .unwrap();
    let saved = storage::durable(&c.state).to_string();
    assert!(!saved.contains(&id));
    // Emulate an OS-assigned PID whose birth time differs from its route's owner.
    c.state.routes[0].process_generation = Some(0);
    c.reconcile().unwrap();
    assert!(c.state.routes.is_empty());
    mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":id,"destination_machine_id":"b"}),
    )
    .unwrap();
    *present.lock().unwrap() = false;
    c.inventory().unwrap();
    assert!(c.state.routes.is_empty());
    mutate(&mut c, "unroute", json!({"machine_id":"a","app_id":id})).unwrap();
    *present.lock().unwrap() = true;
    c.inventory().unwrap();
    assert!(c.state.routes.is_empty());
    assert_eq!(c.state.apps[0].volume, 1.);
}

type PeerSocket = tokio::io::BufReader<tokio::net::TcpStream>;
async fn send_frame(socket: &mut PeerSocket, frame: &peer::Frame) {
    use tokio::io::AsyncWriteExt;
    let mut bytes = serde_json::to_vec(frame).unwrap();
    bytes.push(b'\n');
    socket.write_all(&bytes).await.unwrap();
}
async fn next_frame(socket: &mut PeerSocket) -> Option<peer::Frame> {
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        socket.read_line(&mut line),
    )
    .await
    .unwrap()
    .ok()?;
    if read == 0 {
        None
    } else {
        Some(serde_json::from_str(&line).unwrap())
    }
}
async fn test_listener() -> (Arc<route_control::api::Service>, u16) {
    test_listener_with_engine(Box::new(FakeEngine)).await
}
async fn test_listener_with_engine(
    engine: Box<dyn Engine>,
) -> (Arc<route_control::api::Service>, u16) {
    let (mut c, _) = controller();
    c.engine = engine;
    for machine in &mut c.state.machines {
        machine.address = "127.0.0.1".into();
    }
    c.state.machines[1].connected = false;
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    c.state.machines[1].control_port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let dir = test_dir("peer-identity");
    let token = storage::token(&dir).unwrap();
    let service = route_control::api::Service::new(c, dir, token, true);
    peer::start(service.clone(), "127.0.0.1".parse().unwrap(), port)
        .await
        .unwrap();
    (service, port)
}
async fn peer_proof(port: u16, key: &ed25519_dalek::SigningKey, forged: bool) -> PeerSocket {
    use ed25519_dalek::Signer;
    let mut socket = PeerSocket::new(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap(),
    );
    let server = next_frame(&mut socket).await.unwrap();
    assert!(
        matches!(server, peer::Frame::Challenge { .. }),
        "no MAC or user id before daemon proof"
    );
    let challenge = peer::Frame::Challenge {
        version: 2,
        id: "b".into(),
        key: key.verifying_key().to_bytes(),
        nonce: "0".repeat(64),
    };
    send_frame(&mut socket, &challenge).await;
    assert!(matches!(
        next_frame(&mut socket).await,
        Some(peer::Frame::Proof { .. })
    ));
    let message =
        serde_json::to_vec(&("any-app-any-speaker daemon proof v2", &challenge, &server)).unwrap();
    let signature = if forged {
        vec![0; 64]
    } else {
        key.sign(&message).to_bytes().to_vec()
    };
    send_frame(&mut socket, &peer::Frame::Proof { signature }).await;
    socket
}
#[tokio::test]
async fn signed_daemon_identity_pins_key_and_blocks_forgery_and_key_change_before_eviction() {
    let (service, port) = test_listener().await;
    let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let mut valid = peer_proof(port, &key, false).await;
    assert!(matches!(
        next_frame(&mut valid).await,
        Some(peer::Frame::Hello { .. })
    ));
    let mut claimed = machine("b", false);
    claimed.address = "127.0.0.1".into();
    claimed.media_port = 52345;
    claimed.mac_address = Some("00:11:22:33:44:55".into());
    send_frame(
        &mut valid,
        &peer::Frame::Hello {
            version: 2,
            machine: claimed.clone(),
            nonce: String::new(),
        },
    )
    .await;
    assert!(matches!(
        next_frame(&mut valid).await,
        Some(peer::Frame::State { .. })
    ));
    assert_eq!(service.snapshot().await.machines[1].media_port, 52345);
    let rank = service.links.lock().await.get("b").unwrap().rank.clone();
    let mut forged = peer_proof(port, &key, true).await;
    assert!(next_frame(&mut forged).await.is_none());
    assert_eq!(
        service.links.lock().await.get("b").unwrap().rank,
        rank,
        "a low chosen nonce and forged proof cannot evict the real daemon"
    );
    let changed = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
    let mut changed_socket = peer_proof(port, &changed, false).await;
    assert!(next_frame(&mut changed_socket).await.is_none());
    assert!(service
        .snapshot()
        .await
        .problems
        .iter()
        .any(|p| p.message.contains("identity changed")));
    assert_eq!(service.links.lock().await.get("b").unwrap().rank, rank);
    assert_eq!(service.snapshot().await.machines[1].media_port, 52345);
    assert_eq!(
        storage::identity(&service.directory).unwrap().to_bytes(),
        service.identity.as_ref().unwrap().to_bytes()
    );
    // A stalled or invalid client did not end the listener; the authentic link still works.
    let mut inventory = State::new(claimed);
    inventory.settings.enabled = false;
    send_frame(
        &mut valid,
        &peer::Frame::State {
            state: inventory,
            sent_t_ms: None,
        },
    )
    .await;
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while service.snapshot().await.machines[1].enabled {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the authenticated peer's inventory is applied");
}
#[tokio::test]
async fn stalled_handshake_times_out_without_sensitive_hello_and_listener_survives() {
    let (service, port) = test_listener().await;
    let mut socket = PeerSocket::new(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap(),
    );
    assert!(matches!(
        next_frame(&mut socket).await,
        Some(peer::Frame::Challenge { .. })
    ));
    let started = std::time::Instant::now();
    assert!(next_frame(&mut socket).await.is_none());
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert!(service.links.lock().await.is_empty());
    let mut another = PeerSocket::new(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap(),
    );
    assert!(matches!(
        next_frame(&mut another).await,
        Some(peer::Frame::Challenge { .. })
    ));
}
#[tokio::test]
async fn superseded_link_cannot_publish_an_authorization_error_over_the_winner() {
    let (service, port) = test_listener().await;
    let key = ed25519_dalek::SigningKey::from_bytes(&[11; 32]);
    let mut old = peer_proof(port, &key, false).await;
    assert!(matches!(next_frame(&mut old).await, Some(peer::Frame::Hello { .. })));
    send_frame(&mut old, &peer::Frame::Hello {
        version: 2, machine: machine("b", false), nonce: String::new(),
    }).await;
    next_frame(&mut old).await.unwrap();
    // Reproduce the rank change from a simultaneous, preferred dial.
    let (sender, _receiver) = tokio::sync::mpsc::channel(2);
    let loser = service.links.lock().await.insert("b".into(), route_control::api::Link {
        rank: "0replacement".into(), sender, warmup: Default::default(),
    }).unwrap();
    send_frame(&mut old, &peer::Frame::Pong { sent_t_ms: 0, can_prepare_output: false }).await;
    while next_frame(&mut old).await.is_some() {}
    drop(loser);
    assert!(service.session_allowed("b", "0replacement").await);
    let state = service.snapshot().await;
    assert!(state.machines[1].connected);
    assert!(!state.problems.iter().any(|p| p.code == "peer_connection"));
}
#[tokio::test]
async fn heartbeat_silence_falls_home_within_about_three_seconds() {
    let (service, port) = test_listener().await;
    let key = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let mut socket = peer_proof(port, &key, false).await;
    assert!(matches!(
        next_frame(&mut socket).await,
        Some(peer::Frame::Hello { .. })
    ));
    send_frame(
        &mut socket,
        &peer::Frame::Hello {
            version: 2,
            machine: machine("b", false),
            nonce: String::new(),
        },
    )
    .await;
    next_frame(&mut socket).await.unwrap();
    service
        .mutate(Mutation {
            path: "route".into(),
            body: json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"}),
        })
        .await
        .unwrap();
    let started = std::time::Instant::now();
    while service.snapshot().await.machines[1].connected {
        assert!(started.elapsed() < std::time::Duration::from_millis(3600));
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(service.snapshot().await.routes[0].state, "fallback");
}

#[test]
fn unsaved_private_after_crash_cannot_recover_or_be_reenabled_by_peers() {
    let (mut c, _) = controller();
    route(&mut c);
    let dir = test_dir("crash-private");
    storage::clean_shutdown(&dir, &c.state).unwrap();
    assert!(
        !storage::load(&dir)
            .unwrap()
            .unwrap()
            .sharing_confirmation_required
    );
    storage::begin_session(&dir).unwrap();
    assert!(
        !storage::load(&dir)
            .unwrap()
            .unwrap()
            .sharing_confirmation_required,
        "an idle crash after a completed save must recover automatically"
    );
    storage::begin_save(&dir).unwrap();
    mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","private":true}),
    )
    .unwrap();
    // The setting was never saved (equivalent to a full disk followed by process death).
    c.state = storage::load(&dir).unwrap().unwrap();
    c.state.machines = vec![machine("a", true), machine("b", false)];
    c.inventory().unwrap();
    let mut output = c.state.outputs[0].clone();
    output.machine_id = "b".into();
    c.state.outputs.push(output);
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].state, "fallback");
    let request = Mutation {
        path: "route".into(),
        body: json!({"machine_id":"a","app_id":"music","destination_machine_id":"b"}),
    };
    assert!(c.mutate_peer(&request).is_err());
    c.mutate_peer(&Mutation {
        path: "unroute".into(),
        body: json!({"machine_id":"a","app_id":"music"}),
    })
    .unwrap();
    assert!(
        c.mutate_peer(&request).is_err(),
        "deleting a route cannot bypass local recovery approval"
    );
    c.mutate(&request).unwrap();
    assert_eq!(c.state.routes[0].state, "active");
}

#[test]
fn saved_marker_and_single_peer_repair() {
    let (mut c, _) = controller();
    route(&mut c);
    let dir = test_dir("saved-marker");
    storage::save(&dir, &c.state).unwrap();
    assert!(dir.join("saved").is_file());
    storage::begin_save(&dir).unwrap();
    assert!(
        storage::load(&dir)
            .unwrap()
            .unwrap()
            .sharing_confirmation_required
    );
    storage::save(&dir, &c.state).unwrap();
    assert!(
        !storage::load(&dir)
            .unwrap()
            .unwrap()
            .sharing_confirmation_required
    );
    storage::pin(&dir, "b", &[1; 32]).unwrap();
    storage::pin(&dir, "c", &[2; 32]).unwrap();
    assert!(storage::pin(&dir, "b", &[3; 32]).is_err());
    assert!(c
        .mutate_peer(&Mutation {
            path: "forget-peer".into(),
            body: json!({"machine_id":"b"})
        })
        .is_err());
    storage::forget_peer(&dir, "b").unwrap();
    storage::pin(&dir, "b", &[3; 32]).unwrap();
    assert!(
        storage::pin(&dir, "c", &[4; 32]).is_err(),
        "other peer pins survive"
    );
    // A failed state replacement leaves no marker even when the old state exists.
    std::fs::remove_file(dir.join("state.json")).unwrap();
    std::fs::create_dir(dir.join("state.json")).unwrap();
    assert!(storage::save(&dir, &c.state).is_err());
    assert!(!dir.join("saved").exists());
}

#[tokio::test]
async fn saved_marker_cannot_be_reinstalled_ahead_of_a_queued_private_change() {
    let (mut c, _) = controller();
    route(&mut c);
    let dir = test_dir("marker-lock-order");
    let token = storage::token(&dir).unwrap();
    storage::save(&dir, &c.state).unwrap();
    let service = route_control::api::Service::new(c, dir.clone(), token, true);
    let held = service.controller.lock().await;
    let pending = service.clone();
    let mutation = tokio::spawn(async move {
        pending
            .mutate(Mutation {
                path: "app".into(),
                body: json!({"machine_id":"a","app_id":"music","private":true}),
            })
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        dir.join("saved").is_file(),
        "invalidation must wait for the same lock as saves"
    );
    drop(held);
    mutation.await.unwrap().unwrap();
    assert!(
        !dir.join("saved").exists(),
        "the completed unsaved Private change must leave recovery blocked"
    );
    assert!(
        storage::load(&dir)
            .unwrap()
            .unwrap()
            .sharing_confirmation_required
    );
}
#[test]
fn one_app_has_one_controller_plan_and_mixer_for_multiple_destinations() {
    struct PlanEngine(Arc<Mutex<Vec<usize>>>);
    impl Engine for PlanEngine {
        fn start(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            panic!("the controller must issue one app plan")
        }
        fn sync_app(
            &mut self,
            _: &App,
            routes: &[(Route, Machine)],
        ) -> Vec<(String, Result<(), String>)> {
            self.0.lock().unwrap().push(routes.len());
            routes.iter().map(|(r, _)| (r.id.clone(), Ok(()))).collect()
        }
        fn receive(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn fallback(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn mix(&mut self, _: &App) -> Result<(), String> {
            panic!("the plan owns its mixer")
        }
        fn stats(&self, _: &Route) -> Stats {
            Stats::default()
        }
    }
    let (mut c, _) = controller();
    route(&mut c);
    let mut extra = c.state.routes[0].clone();
    extra.id = "second".into();
    c.state.routes.push(extra);
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(PlanEngine(calls.clone()));
    c.reconcile().unwrap();
    assert_eq!(*calls.lock().unwrap(), vec![2]);
}

#[test]
fn tailscale_identity_change_keeps_preferences_but_stops_old_routes() {
    let (mut c, _) = controller();
    route(&mut c);
    mutate(
        &mut c,
        "app",
        json!({"machine_id":"a","app_id":"music","private":true}),
    )
    .unwrap();
    c.state.adopt_identity("new-stable-id");
    assert_eq!(c.state.this_machine_id, "new-stable-id");
    assert!(c.state.routes.is_empty());
    assert!(c.state.apps.is_empty());
    assert!(c.state.sharing_confirmation_required);
    assert!(storage::durable(&c.state)["app_preferences"]["music"]["private"] == true);
    assert!(c
        .state
        .problems
        .iter()
        .any(|p| p.code == "identity_changed"));
}

#[test]
fn real_virtual_capture_feedback_is_refused_by_topology() {
    let (mut c, _) = controller();
    c.engine = Box::new(RecordingEngine(Arc::new(Mutex::new(vec![]))));
    c.state.outputs[1].id = "capture-input".into();
    let error=mutate(&mut c,"route",json!({"machine_id":"a","app_id":"music","destination_machine_id":"b","output_id":"capture-input"})).unwrap_err();
    assert!(error.message.contains("feedback"));
    assert!(c.state.routes.is_empty());
    let error = mutate(&mut c, "places", json!({"machine_id":"a","app_id":"music","home":false,"destinations":[{"machine_id":"b","output_id":"capture-input"}]})).unwrap_err();
    assert!(error.message.contains("feedback"));
    assert!(c.state.routes.is_empty());
}

#[test]
fn app_failure_backs_off_only_its_route_and_keeps_other_apps_playing() {
    struct Errors(Arc<Mutex<Vec<BackendError>>>);
    impl Backend for Errors {
        fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
            Ok(vec![])
        }
        fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
            Ok(vec![])
        }
        fn capture_permission(&self) -> Permission {
            Permission::NotNeeded
        }
        fn capture(
            &self,
            _: &CaptureTarget,
            _: &CaptureOptions,
        ) -> Result<Box<dyn CaptureStream>, BackendError> {
            panic!("no capture")
        }
        fn open_output(
            &self,
            _: &OutputId,
            _: Format,
            _: Audibility,
        ) -> Result<Box<dyn RenderStream>, BackendError> {
            panic!("no output")
        }
        fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
            Ok(())
        }
        fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
            Ok(())
        }
        fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
        fn take_errors(&self) -> Vec<BackendError> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }
    let (mut c, _) = controller();
    let mut second = c.state.apps[0].clone();
    second.id = "second".into();
    c.state.apps.push(second);
    route(&mut c);
    mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":"second","destination_machine_id":"b"}),
    )
    .unwrap();
    let errors = Arc::new(Mutex::new(vec![BackendError::App(
        AppId("music".into()),
        "capture disconnected".into(),
    )]));
    c.backend = Arc::new(Errors(errors));
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    for _ in 0..10 {
        c.reconcile().unwrap();
    }
    let failed = c.state.routes.iter().find(|r| r.app_id == "music").unwrap();
    let playing = c
        .state
        .routes
        .iter()
        .find(|r| r.app_id == "second")
        .unwrap();
    assert_eq!(failed.state, "fallback");
    assert_eq!(playing.state, "active");
    let calls = calls.lock().unwrap();
    assert!(!calls.contains(&format!("start:{}", failed.id)));
    assert!(!calls.contains(&format!("stop:{}", playing.id)));
    assert!(calls.contains(&format!("start:{}", playing.id)));
}

#[tokio::test]
async fn media_reports_pass_both_ways_while_controller_is_locked() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Probe(Arc<AtomicUsize>);
    impl MediaLink for Probe {
        fn reports(&self, _: &str) -> Vec<MediaReport> {
            vec![MediaReport {
                route_id: "probe".into(),
                stream_id: 1,
                healthy: true,
                stats: Stats::default(),
            }]
        }
        fn accept(&self, _: &str, _: Vec<MediaReport>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    impl Engine for Probe {
        fn media_link(&self) -> Option<Arc<dyn MediaLink>> {
            Some(Arc::new(Probe(self.0.clone())))
        }
        fn start(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn receive(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn fallback(&mut self, _: &Route) -> Result<(), String> {
            Ok(())
        }
        fn mix(&mut self, _: &App) -> Result<(), String> {
            Ok(())
        }
        fn stats(&self, _: &Route) -> Stats {
            Stats::default()
        }
    }
    let accepted = Arc::new(AtomicUsize::new(0));
    let (service, port) = test_listener_with_engine(Box::new(Probe(accepted.clone()))).await;
    let key = ed25519_dalek::SigningKey::from_bytes(&[17; 32]);
    let mut socket = peer_proof(port, &key, false).await;
    assert!(matches!(
        next_frame(&mut socket).await,
        Some(peer::Frame::Hello { .. })
    ));
    let mut claimed = machine("b", false);
    claimed.address = "127.0.0.1".into();
    send_frame(
        &mut socket,
        &peer::Frame::Hello {
            version: 2,
            machine: claimed.clone(),
            nonce: String::new(),
        },
    )
    .await;
    assert!(matches!(
        next_frame(&mut socket).await,
        Some(peer::Frame::State { .. })
    ));
    let held = service.controller.lock().await;
    // A structural update is deliberately stuck ahead of the incoming report.
    send_frame(
        &mut socket,
        &peer::Frame::State {
            sent_t_ms: None,
            state: State::new(claimed),
        },
    )
    .await;
    send_frame(&mut socket, &peer::Frame::Media { reports: vec![] }).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut saw_report = false;
    while tokio::time::Instant::now() < deadline {
        if matches!(
            next_frame(&mut socket).await,
            Some(peer::Frame::Media { .. })
        ) {
            saw_report = true;
            break;
        }
    }
    assert!(saw_report);
    // An already queued outgoing report can arrive before the just-sent input.
    while accepted.load(Ordering::Relaxed) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert_eq!(accepted.load(Ordering::Relaxed), 1);
    drop(held);
}

#[test]
fn sleep_restores_before_announcement_and_wake_has_no_failure_backoff() {
    let (mut c, _) = controller();
    route(&mut c);
    let calls = Arc::new(Mutex::new(vec![]));
    c.engine = Box::new(RecordingEngine(calls.clone()));
    for machine in ["a", "b"] {
        c.power(machine, true).unwrap();
        assert_eq!(c.state.routes[0].state, "fallback");
        assert!(calls.lock().unwrap().iter().any(|s| s.starts_with("stop:")));
        for _ in 0..30 {
            c.reconcile().unwrap();
        }
        assert!(!c.state.problems.iter().any(|p| p.code == "retry_backoff"));
        c.power(machine, false).unwrap();
        assert_eq!(c.state.routes[0].state, "active");
    }
}

#[test]
fn named_output_falls_to_default_and_returns_without_forgetting_preference() {
    let (mut c, _) = controller();
    let mut named = c.state.outputs[1].clone();
    named.id = "headphones".into();
    named.is_default = false;
    c.state.outputs.push(named.clone());
    mutate(&mut c, "route", json!({"machine_id":"a","app_id":"music","destination_machine_id":"b","output_id":"headphones"})).unwrap();
    c.state.outputs.retain(|o| o.id != "headphones");
    c.state.outputs[1].sample_rate = 44100;
    c.reconcile().unwrap();
    let r = &c.state.routes[0];
    assert_eq!(r.state, "active");
    assert_eq!(r.output_id, "headphones");
    assert_eq!(r.effective_output_id, "default");
    assert!(r.stats.not_bit_exact);
    assert!(r.problems.iter().any(|p| p.code == "output_changed"));
    c.state.outputs.push(named);
    c.reconcile().unwrap();
    assert_eq!(c.state.routes[0].effective_output_id, "headphones");
    assert!(!c.state.routes[0].stats.not_bit_exact);
}

#[tokio::test]
async fn fake_discovery_address_loss_and_return_preserve_saved_route_intent() {
    use std::time::Duration;
    let (mut c, _) = controller();
    route(&mut c);
    let own = c.state.machines[0].clone();
    let peer = c.state.machines[1].clone();
    let directory = test_dir("network-change");
    let token = storage::token(&directory).unwrap();
    storage::save(&directory, &c.state).unwrap();
    let service = route_control::api::Service::new(c, directory.clone(), token, true);
    let mut gone = own.clone();
    gone.online = false;
    service
        .discovery_result(Ok(vec![gone, peer.clone()]), Duration::ZERO)
        .await;
    assert_eq!(service.snapshot().await.routes[0].state, "fallback");
    assert_eq!(storage::load(&directory).unwrap().unwrap().routes.len(), 1);
    let mut changed = own;
    changed.address = "100.64.0.99".into();
    service
        .discovery_result(Ok(vec![changed, peer]), Duration::ZERO)
        .await;
    assert!(
        !service.snapshot().await.machines[1].connected,
        "changed sockets require a fresh authenticated link"
    );
    assert_eq!(
        service.snapshot().await.routes[0].destination_machine_id,
        "b"
    );
}

#[tokio::test]
async fn fake_discovery_rebinds_control_listener_on_loopback_without_network_changes() {
    use std::time::Duration;
    let (service, port) = test_listener_with_engine(Box::new(FakeEngine)).await;
    let mut machines = service.snapshot().await.machines;
    // macOS does not bind a second IPv4 loopback address without an alias.
    // Use the system's IPv6 loopback and require the old IPv4 listener to close.
    let new_address = std::net::Ipv6Addr::LOCALHOST;
    machines.iter_mut().find(|m| m.is_self).unwrap().address = new_address.to_string();
    service.discovery_result(Ok(machines), Duration::ZERO).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if matches!(
            tokio::time::timeout_at(until, tokio::net::TcpStream::connect((new_address, port))).await,
            Ok(Ok(_))
        )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "control listener did not rebind"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
}

#[test]
fn fake_backend_output_events_move_named_and_default_routes_and_return_them() {
    struct Changing(Arc<Mutex<Vec<OutputInfo>>>, Arc<Mutex<Vec<BackendError>>>);
    impl Backend for Changing {
        fn take_errors(&self) -> Vec<BackendError> {
            std::mem::take(&mut *self.1.lock().unwrap())
        }
        fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
            Inventory(Arc::new(Mutex::new(true)), None).list_apps()
        }
        fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn capture_permission(&self) -> Permission {
            Permission::NotNeeded
        }
        fn capture(
            &self,
            _: &CaptureTarget,
            _: &CaptureOptions,
        ) -> Result<Box<dyn CaptureStream>, BackendError> {
            panic!("control fixture")
        }
        fn open_output(
            &self,
            _: &OutputId,
            _: Format,
            _: Audibility,
        ) -> Result<Box<dyn RenderStream>, BackendError> {
            panic!("control fixture")
        }
        fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
            Ok(())
        }
        fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
            Ok(())
        }
        fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
    }
    let (mut c, _) = controller();
    let default = OutputInfo {
        id: OutputId("default".into()),
        display_name: "Default".into(),
        is_default: true,
        is_virtual: false,
        sample_rate: 48000,
        channels: 2,
    };
    let mut named = default.clone();
    named.id = OutputId("headphones".into());
    named.is_default = false;
    let outputs = Arc::new(Mutex::new(vec![default.clone(), named.clone()]));
    let errors = Arc::new(Mutex::new(vec![]));
    c.backend = Arc::new(Changing(outputs.clone(), errors.clone()));
    c.inventory().unwrap();
    mutate(&mut c,"route",json!({"machine_id":"a","app_id":"music","destination_machine_id":"a","output_id":"headphones"})).unwrap();
    outputs.lock().unwrap().retain(|o| o.id.0 != "headphones");
    outputs.lock().unwrap()[0].sample_rate = 44100;
    errors
        .lock()
        .unwrap()
        .push(BackendError::OutputNotFound(OutputId("headphones".into())));
    c.backend_event(BackendEvent::OutputsChanged).unwrap();
    assert_eq!(c.state.routes[0].state, "active");
    assert_eq!(c.state.routes[0].effective_output_id, "default");
    assert!(c.state.routes[0].stats.not_bit_exact);
    outputs.lock().unwrap().push(named);
    c.backend_event(BackendEvent::OutputsChanged).unwrap();
    assert_eq!(c.state.routes[0].effective_output_id, "headphones");
    mutate(
        &mut c,
        "unroute",
        json!({"machine_id":"a","app_id":"music"}),
    )
    .unwrap();
    mutate(
        &mut c,
        "route",
        json!({"machine_id":"a","app_id":"music","destination_machine_id":"a"}),
    )
    .unwrap();
    for output in outputs.lock().unwrap().iter_mut() {
        output.is_default = output.id.0 == "headphones";
    }
    c.backend_event(BackendEvent::DefaultOutputChanged).unwrap();
    assert_eq!(c.state.routes[0].effective_output_id, "headphones");
}

#[tokio::test]
async fn heartbeat_rtt_and_icons_share_authenticated_control_without_controller_work() {
    use std::time::Duration;
    tokio::time::timeout(Duration::from_secs(5), async {
        let (service, port) = test_listener().await;
        let key = ed25519_dalek::SigningKey::from_bytes(&[17; 32]);
        let mut socket = peer_proof(port, &key, false).await;
        assert!(matches!(
            next_frame(&mut socket).await,
            Some(peer::Frame::Hello { .. })
        ));
        let mut claimed = machine("b", false);
        claimed.address = "127.0.0.1".into();
        send_frame(
            &mut socket,
            &peer::Frame::Hello {
                version: 2,
                machine: claimed.clone(),
                nonce: String::new(),
            },
        )
        .await;
        let ping = match next_frame(&mut socket).await.unwrap() {
            peer::Frame::State {
                sent_t_ms: Some(t), ..
            } => t,
            other => panic!("{other:?}"),
        };
        send_frame(&mut socket, &peer::Frame::Pong { sent_t_ms: ping, can_prepare_output: false }).await;
        tokio::time::timeout(Duration::from_secs(1), async {
            while service
                .history
                .lock()
                .unwrap()
                .rtt
                .get("b")
                .copied()
                .flatten()
                .is_none()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let mut png = vec![0; 33];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&128u32.to_be_bytes());
        png[20..24].copy_from_slice(&128u32.to_be_bytes());
        let own_id = icons::id(&png);
        service
            .update(|c| {
                c.state.apps[0].icon_id = Some(own_id.clone());
                c.state
                    .local_icons
                    .0
                    .lock()
                    .unwrap()
                    .pngs
                    .insert(own_id.clone(), Arc::new(png.clone()));
                Ok(())
            })
            .await
            .unwrap();
        send_frame(
            &mut socket,
            &peer::Frame::IconRequest { id: own_id.clone() },
        )
        .await;
        loop {
            if let peer::Frame::IconReply { id, png: reply } = next_frame(&mut socket)
                .await
                .expect("the authenticated link remains open")
            {
                assert_eq!(id, own_id);
                assert_eq!(reply.as_deref(), Some(png.as_slice()));
                break;
            }
        }
        let foreign_id = "f".repeat(16);
        send_frame(
            &mut socket,
            &peer::Frame::IconRequest {
                id: foreign_id.clone(),
            },
        )
        .await;
        loop {
            if let peer::Frame::IconReply { id, png } = next_frame(&mut socket)
                .await
                .expect("the authenticated link remains open")
            {
                assert_eq!(id, foreign_id);
                assert!(png.is_none());
                break;
            }
        }
        png.push(1);
        let peer_id = icons::id(&png);
        let mut inventory = State::new(claimed);
        let mut app = service.snapshot().await.apps[0].clone();
        app.machine_id = "b".into();
        app.icon_id = Some(peer_id.clone());
        inventory.apps.push(app);
        send_frame(
            &mut socket,
            &peer::Frame::State {
                state: inventory,
                sent_t_ms: Some(17),
            },
        )
        .await;
        loop {
            if let peer::Frame::Pong { sent_t_ms, .. } = next_frame(&mut socket)
                .await
                .expect("the authenticated link remains open")
            {
                assert_eq!(sent_t_ms, 17);
                break;
            }
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            while !service
                .snapshot()
                .await
                .apps
                .iter()
                .any(|a| a.machine_id == "b" && a.icon_id.as_ref() == Some(&peer_id))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let fetch_service = service.clone();
        let requested = peer_id.clone();
        let fetched = tokio::spawn(async move {
            tokio::join!(
                fetch_service.icon(&requested),
                fetch_service.icon(&requested)
            )
        });
        loop {
            if let peer::Frame::IconRequest { id } = next_frame(&mut socket)
                .await
                .expect("the authenticated link remains open")
            {
                assert_eq!(id, peer_id);
                send_frame(
                    &mut socket,
                    &peer::Frame::IconReply {
                        id,
                        png: Some(png.clone()),
                    },
                )
                .await;
                break;
            }
        }
        let (one, two) = fetched.await.unwrap();
        assert_eq!(one.as_deref(), Some(&png));
        assert_eq!(one, two);
        assert_eq!(service.icon(&peer_id).await.as_deref(), Some(&png));
        // An owner never serves its peer cache back as if it owned that app.
        assert!(service.owned_icon(&peer_id).is_none());
    })
    .await
    .expect("control icons and heartbeat complete promptly");
}
