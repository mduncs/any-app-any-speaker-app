use route_control::{storage, Controller, FakeEngine, Machine, Mutation, State};
use serde_json::json;
use std::sync::Arc;

fn controller() -> Controller {
    let backend = Arc::new(backend_null::NullBackend::default());
    let mut c = Controller {
        state: State::new(Machine {
            media_available: None,
            console_locked: false,
            network: None,
            id: "here".into(),
            name: "Here".into(),
            platform: "test".into(),
            address: "100.64.0.1".into(),
            online: true,
            enabled: true,
            connected: true,
            is_self: true,
            user_id: "user".into(),
            mac_address: None,
            link: "tailnet".into(),
            control_port: 47310,
            media_port: 47311,
        }),
        backend,
        engine: Box::new(FakeEngine),
    };
    c.inventory().unwrap();
    let mut peer = c.state.machines[0].clone();
    peer.id = "away".into();
    peer.is_self = false;
    c.state.machines.push(peer);
    let mut output = c.state.outputs[0].clone();
    output.machine_id = "away".into();
    c.state.outputs.push(output);
    c
}
fn route(c: &mut Controller, machine: &str, output: &str) {
    c.mutate(&Mutation {
        path: "route".into(),
        body: json!({
            "machine_id":"here", "app_id":backend_null::NullBackend::app_id().0,
            "destination_machine_id":machine, "output_id":output
        }),
    })
    .unwrap();
}
#[test]
fn selecting_recorded_home_releases_routes_and_persists_home() {
    let mut c = controller();
    route(&mut c, "away", "null:timer");
    let saved = storage::durable(&c.state);
    assert_eq!(saved["routes"][0]["home_output_id"], "null:timer");
    assert_eq!(saved["routes"][0]["home_follows_default"], true);
    route(&mut c, "here", "null:timer");
    assert!(c.state.routes.is_empty());
    assert_eq!(storage::durable(&c.state)["routes"], json!([]));
}
#[test]
fn following_default_counts_new_default_as_home_but_other_output_stays_routed() {
    let mut c = controller();
    route(&mut c, "away", "null:timer");
    c.state.outputs[0].is_default = false;
    let mut output = c.state.outputs[0].clone();
    output.id = "new-default".into();
    output.is_default = true;
    c.state.outputs.push(output);
    let mut other = c.state.outputs[0].clone();
    other.id = "other".into();
    c.state.outputs.push(other);
    route(&mut c, "here", "other");
    assert!(!c.state.routes.is_empty());
    assert!(c
        .state
        .routes
        .iter()
        .all(|r| r.home_output_id.as_deref() == Some("null:timer")));
    route(&mut c, "here", "new-default");
    assert!(c.state.routes.is_empty());
}
#[test]
fn fixed_home_does_not_follow_default_and_unknown_home_does_not_guess() {
    let mut c = controller();
    route(&mut c, "away", "null:timer");
    c.state.routes[0].home_follows_default = false;
    let mut output = c.state.outputs[0].clone();
    output.id = "new-default".into();
    output.is_default = true;
    c.state.outputs[0].is_default = false;
    c.state.outputs.push(output);
    route(&mut c, "here", "new-default");
    assert!(!c.state.routes.is_empty());
    for r in &mut c.state.routes {
        r.home_output_id = None;
    }
    route(&mut c, "here", "null:timer");
    assert!(!c.state.routes.is_empty());
}

fn places(
    c: &mut Controller,
    home: bool,
    destinations: serde_json::Value,
) -> Result<(), route_control::ControlError> {
    c.mutate(&Mutation { path: "places".into(), body: json!({"machine_id":"here", "app_id":backend_null::NullBackend::app_id().0, "home":home, "destinations":destinations}) })
}
#[test]
fn places_move_add_remove_last_and_disable() {
    let mut c = controller();
    let mut second = c.state.machines[1].clone();
    second.id = "second".into();
    c.state.machines.push(second);
    let mut output = c.state.outputs[1].clone();
    output.machine_id = "second".into();
    c.state.outputs.push(output);
    route(&mut c, "away", "null:timer");
    route(&mut c, "second", "null:timer");
    assert_eq!(c.state.routes.len(), 1);
    assert_eq!(c.state.routes[0].destination_machine_id, "second");
    let before = c.state.routes.clone();
    let e = places(&mut c, true, json!([{"machine_id":"away"}])).unwrap_err();
    assert_eq!(e.code, "multiple_places_off");
    assert_eq!(before, c.state.routes);
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":true}),
    })
    .unwrap();
    places(
        &mut c,
        true,
        json!([{"machine_id":"second"}, {"machine_id":"away"}]),
    )
    .unwrap();
    assert_eq!(c.state.routes.len(), 2);
    assert!(c.state.apps[0].plays_home);
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":false}),
    })
    .unwrap();
    // Home was newly added in the same replacement and is the latest place.
    assert!(c.state.routes.is_empty());
    assert!(c.state.apps[0].plays_home);
    places(&mut c, false, json!([])).unwrap();
    assert!(c.state.routes.is_empty());
    assert!(c.state.apps[0].plays_home);
}
#[test]
fn bad_full_set_is_atomic_and_disable_keeps_latest_destination() {
    let mut c = controller();
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":true}),
    })
    .unwrap();
    places(&mut c, false, json!([{"machine_id":"away"}])).unwrap();
    let before = c.state.routes.clone();
    assert!(places(
        &mut c,
        true,
        json!([{"machine_id":"away"}, {"machine_id":"missing"}])
    )
    .is_err());
    assert_eq!(before, c.state.routes);
    places(&mut c, true, json!([{"machine_id":"away"}])).unwrap();
    let mut second = c.state.machines[1].clone();
    second.id = "second".into();
    c.state.machines.push(second);
    let mut output = c.state.outputs[1].clone();
    output.machine_id = "second".into();
    c.state.outputs.push(output);
    route(&mut c, "second", "null:timer");
    c.state.routes.reverse(); // Peer inventory may sort routes by their random IDs.
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":false}),
    })
    .unwrap();
    assert_eq!(c.state.routes.len(), 1);
    assert_eq!(c.state.routes[0].destination_machine_id, "second");
    assert!(!c.state.apps[0].plays_home);
}

#[test]
fn history_frees_route_and_link_rings_on_stop_and_profiles_come_from_engine_policy() {
    let mut c = controller();
    route(&mut c, "away", "null:timer");
    let id = c.state.routes[0].id.clone();
    let mut history = route_control::history::History::default();
    history.sample(&c.state, 1000);
    assert!(history.get(Some(&id), None, None).is_ok());
    assert!(history.get(None, Some("away"), None).is_ok());
    places(&mut c, false, json!([])).unwrap();
    c.state.machines[1].connected = false;
    history.sync(&c.state);
    assert_eq!(
        history.get(Some(&id), None, None).err().unwrap().status,
        404
    );
    assert_eq!(
        history.get(None, Some("away"), None).err().unwrap().status,
        404
    );
    for profile in &c.state.profiles {
        assert_eq!(profile.ceiling_ms, profile.id.ceiling_ms());
    }
}
#[test]
fn stale_route_does_not_claim_destination_failure_and_parser_text_is_private() {
    let mut c = controller();
    route(&mut c, "away", "null:timer");
    c.state.apps.clear();
    c.state.machines[1].connected = false;
    c.reconcile().unwrap();
    assert!(c.state.routes[0].problems.is_empty());
    assert!(c.state.problems.iter().all(|p| p.route_id.is_none()));
    let p = route_control::Problem::new(
        "capture",
        "com.apple.Music: permission missing: OS error 7",
        None,
        None,
    );
    assert!(!p.message.contains("com.apple"));
    assert!(!p.message.contains("OS error"));
    let p = route_control::Problem::new(
        "saved_state",
        "expected value at line 1 column 1",
        None,
        None,
    );
    assert!(!p.message.contains("line 1"));
}

#[test]
fn implicit_home_predates_a_new_remote_place() {
    let mut c = controller();
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":true}),
    })
    .unwrap();
    places(&mut c, true, json!([{"machine_id":"away"}])).unwrap();
    c.mutate(&Mutation {
        path: "settings".into(),
        body: json!({"allow_multiple_places":false}),
    })
    .unwrap();
    assert_eq!(c.state.routes.len(), 1);
    assert!(!c.state.apps[0].plays_home);
}
/// A replayer such as iQualize is named for a move between this machine's
/// outputs too, by the output's name (md, 11-09: headphones to speakers).
struct Replayed;
impl route_control::Engine for Replayed {
    fn start(&mut self, r: &route_control::Route, m: &Machine) -> Result<(), String> {
        FakeEngine.start(r, m)
    }
    fn receive(&mut self, r: &route_control::Route, m: &Machine) -> Result<(), String> {
        FakeEngine.receive(r, m)
    }
    fn stop(&mut self, r: &route_control::Route) -> Result<(), String> {
        FakeEngine.stop(r)
    }
    fn fallback(&mut self, r: &route_control::Route) -> Result<(), String> {
        FakeEngine.fallback(r)
    }
    fn mix(&mut self, a: &route_control::App) -> Result<(), String> {
        FakeEngine.mix(a)
    }
    fn stats(&self, r: &route_control::Route) -> route_control::Stats {
        let mut s = FakeEngine.stats(r);
        s.backend = json!({"replayed_here": ["iQualize"]});
        s
    }
}
#[test]
fn replayer_is_named_for_a_move_between_this_machines_outputs() {
    let mut c = controller();
    c.engine = Box::new(Replayed);
    let mut other = c.state.outputs[0].clone();
    other.id = "speakers".into();
    other.name = "Desk Speakers".into();
    other.is_default = false;
    c.state.outputs.push(other);
    route(&mut c, "here", "speakers");
    c.reconcile().unwrap();
    let route = &c.state.routes[0];
    assert_eq!(route.state, "active");
    let problem = route.problems.iter().find(|p| p.code == "replayed_here").expect("replay problem");
    assert!(problem.message.contains("iQualize"), "{}", problem.message);
    assert!(problem.message.contains("only on Desk Speakers"), "{}", problem.message);
}
