use crate::{is_input, is_input_feed, Input, InputFeed};
use audio_types::{AppId, Backend};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Live,
    Watch,
    #[default]
    Listen,
}
impl Profile {
    pub fn ceiling_ms(self) -> f64 {
        match self {
            Self::Live => 25.,
            Self::Watch => 100.,
            Self::Listen => 500.,
        }
    }
}
pub fn category_profile(category: &str) -> Profile {
    match category {
        "game" | "call" | "instrument" => Profile::Live,
        "video" | "browser" => Profile::Watch,
        _ => Profile::Listen,
    }
}
pub fn category_for(id: &str) -> &'static str {
    let id = id.to_lowercase();
    if ["discord", "zoom", "teams", "facetime"]
        .iter()
        .any(|s| id.contains(s))
    {
        "call"
    } else if ["safari", "chrome", "firefox", "msedge", "browser"]
        .iter()
        .any(|s| id.contains(s))
    {
        "browser"
    } else if ["spotify", "music", "feishin"]
        .iter()
        .any(|s| id.contains(s))
    {
        "music"
    } else {
        "unknown"
    }
}
fn control_port() -> u16 {
    47310
}
fn media_port() -> u16 {
    47311
}
fn enabled() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub address: String,
    pub online: bool,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub connected: bool,
    /// The control session and UDP listener have independent lifetimes.
    /// Older peers do not advertise listener health.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_available: Option<bool>,
    #[serde(default)]
    pub console_locked: bool,
    #[serde(default)]
    pub is_self: bool,
    pub user_id: String,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub network: Option<Network>,
    #[serde(default = "control_port")]
    pub control_port: u16,
    #[serde(default = "media_port")]
    pub media_port: u16,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Network {
    pub kind: String,
    pub band_ghz: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProfileInfo {
    pub id: Profile,
    pub ceiling_ms: f64,
}
fn profiles() -> Vec<ProfileInfo> {
    [Profile::Listen, Profile::Watch, Profile::Live]
        .into_iter()
        .map(|id| ProfileInfo {
            id,
            ceiling_ms: id.ceiling_ms(),
        })
        .collect()
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct App {
    #[serde(default)]
    pub icon_id: Option<String>,
    #[serde(default = "enabled")]
    pub plays_home: bool,
    pub machine_id: String,
    pub id: String,
    pub name: String,
    pub category: String,
    pub profile: Profile,
    pub volume: f32,
    pub muted: bool,
    pub private: bool,
    pub is_playing: bool,
    #[serde(default)]
    pub temporary: bool,
    pub level_left: f32,
    pub level_right: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppPreference {
    pub profile: Profile,
    pub volume: f32,
    pub muted: bool,
    pub private: bool,
}
impl From<&App> for AppPreference {
    fn from(app: &App) -> Self {
        Self {
            profile: app.profile,
            volume: app.volume,
            muted: app.muted,
            private: app.private,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Output {
    pub machine_id: String,
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
    pub sample_rate: u32,
    pub level_left: f32,
    pub level_right: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Rules {
    pub profile_by_app: bool,
    pub fallback_home: bool,
    pub wake: bool,
    pub feedback_guard: bool,
    pub ducking: bool,
    pub follow_me: bool,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            profile_by_app: true,
            fallback_home: true,
            wake: true,
            feedback_guard: true,
            ducking: false,
            follow_me: false,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    #[serde(default)]
    pub allow_multiple_places: bool,
    pub enabled: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_multiple_places: false,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Problem {
    pub code: String,
    pub message: String,
    pub route_id: Option<String>,
    pub machine_id: Option<String>,
}
impl Problem {
    pub fn new(
        code: &str,
        message: impl Into<String>,
        route_id: Option<String>,
        machine_id: Option<String>,
    ) -> Self {
        let message = message.into();
        let message = if has_technical_detail(&message) {
            plain_error(&message).into()
        } else {
            message
        };
        Self {
            code: code.into(),
            message,
            route_id,
            machine_id,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub time_ms: u64,
    pub message: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Stats {
    pub required_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_reason: Option<String>,
    /// Conversion at the source, independent of destination mixing/resampling.
    pub source_not_bit_exact: bool,
    pub playout_restarts: u64,
    /// Negotiated on the authenticated control link; never persisted.
    pub stream_id: Option<u64>,
    pub test_signal: bool,
    pub not_bit_exact: bool,
    pub quantized_samples: u64,
    pub clipped_samples: u64,
    pub device_frames: u64,
    pub device_underruns: u64,
    pub capture_frames: u64,
    pub capture_overruns: u64,
    pub capture_glitches: u64,
    pub verifier_checked_frames: u64,
    pub verifier_errors: u64,
    pub device_tap_frames: u64,
    pub device_tap_errors: u64,
    pub engine: Value,
    pub transport: Value,
    pub backend: Value,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub path: String,
    pub direct: Option<bool>,
    pub media_port: Option<u16>,
    pub delay_ms: Option<f64>,
    pub ceiling_ms: f64,
    pub capture_ms: Option<f64>,
    pub packetization_ms: Option<f64>,
    pub device_ms: Option<f64>,
    pub playout_ms: Option<f64>,
    pub network_ms: Option<f64>,
    pub buffer_ms: Option<f64>,
    pub output_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub jitter_history_ms: Vec<f64>,
    pub packets_sent: Option<u64>,
    pub packets_lost: Option<u64>,
    pub packets_late: Option<u64>,
    pub dropouts: Option<u64>,
    pub concealed_frames: Option<u64>,
    pub drift_ppm: Option<f64>,
    pub silence_corrections: Option<u64>,
    pub quiet_corrections: Option<u64>,
    pub forced_corrections: Option<u64>,
    pub resampling: Option<bool>,
    pub bit_exact: Option<bool>,
    pub fallback_gap_ms: Option<f64>,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Route {
    pub id: String,
    pub source_machine_id: String,
    pub app_id: String,
    pub destination_machine_id: String,
    pub output_id: String,
    pub profile: Profile,
    #[serde(default)]
    pub follow_default_output: bool,
    #[serde(default)]
    pub home_output_id: Option<String>,
    #[serde(default)]
    pub home_follows_default: bool,
    #[serde(skip)]
    pub process_generation: Option<u128>,
    pub state: String,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    pub effective_machine_id: String,
    pub effective_output_id: String,
    pub stats: Stats,
    pub problems: Vec<Problem>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// Local setup only; cleared explicitly by for_peer and never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearby: Option<crate::nearby::Status>,
    #[serde(skip)]
    pub local_icons: crate::icons::Store,
    #[serde(default = "profiles")]
    pub profiles: Vec<ProfileInfo>,
    #[serde(skip)]
    pub(crate) home_places: BTreeSet<String>,
    #[serde(skip)]
    pub(crate) home_last: BTreeSet<String>,
    #[serde(skip)]
    pub(crate) place_order: BTreeMap<String, u64>,
    #[serde(skip)]
    pub(crate) place_clock: u64,
    pub revision: u64,
    pub this_machine_id: String,
    pub machines: Vec<Machine>,
    pub apps: Vec<App>,
    /// Local device inventory and inputs actively being sent to us, never apps.
    #[serde(default)]
    pub inputs: Vec<Input>,
    /// Updated peers explicitly support pinned input outputs (no speaker fallback).
    #[serde(default)]
    pub input_receivers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_feeds: Vec<InputFeed>,
    pub outputs: Vec<Output>,
    pub routes: Vec<Route>,
    pub rules: Rules,
    pub settings: Settings,
    pub problems: Vec<Problem>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub sharing_confirmation_required: bool,
    #[serde(skip)]
    pub(crate) locally_confirmed_apps: BTreeSet<String>,
    // Storage writes this separately. Preferences never become peer claims.
    #[serde(skip)]
    pub(crate) pid_generations: BTreeMap<String, u128>,
    #[serde(skip)]
    pub(crate) app_preferences: BTreeMap<String, AppPreference>,
    #[serde(skip)]
    retries: BTreeMap<String, Retry>,
    #[serde(skip)]
    peer_retries: BTreeMap<String, std::time::Instant>,
    #[serde(skip)]
    pub sleeping: BTreeSet<String>,
}
impl State {
    pub fn new(machine: Machine) -> Self {
        Self {
            nearby: None,
            local_icons: Default::default(),
            profiles: profiles(),
            home_places: BTreeSet::new(),
            home_last: BTreeSet::new(),
            place_order: BTreeMap::new(),
            place_clock: 0,
            revision: 0,
            this_machine_id: machine.id.clone(),
            input_receivers: BTreeSet::from([machine.id.clone()]),
            input_feeds: vec![],
            inputs: vec![],
            machines: vec![machine],
            apps: vec![],
            outputs: vec![],
            routes: vec![],
            rules: Rules::default(),
            settings: Settings::default(),
            problems: vec![],
            notice: None,
            sharing_confirmation_required: false,
            locally_confirmed_apps: BTreeSet::new(),
            app_preferences: BTreeMap::new(),
            retries: BTreeMap::new(),
            peer_retries: BTreeMap::new(),
            sleeping: BTreeSet::new(),
            pid_generations: BTreeMap::new(),
        }
    }
    pub fn adopt_identity(&mut self, id: &str) {
        if self.this_machine_id == id {
            return;
        }
        // Installing Tailscale for the first time isn't an account switch.
        // With no previous sharing intent there's nothing to revoke and no
        // reason to warn that saved routes were stopped.
        let first_login = self.this_machine_id == "waiting-for-tailscale" && self.routes.is_empty();
        self.this_machine_id = id.into();
        self.routes.clear();
        self.apps.clear();
        self.inputs.clear();
        self.input_feeds.clear();
        self.input_receivers = BTreeSet::from([id.to_owned()]);
        self.outputs.clear();
        self.sharing_confirmation_required |= !first_login;
        self.locally_confirmed_apps.clear();
        self.pid_generations.clear();
        self.retries.clear();
        self.peer_retries.clear();
        if !first_login {
            self.problems.push(Problem::new("identity_changed","Tailscale signed in with a new computer identity. Saved routes were stopped; choose their destinations again.",None,None));
        }
    }
    pub fn home_output(&self, machine: &str) -> String {
        self.outputs
            .iter()
            .find(|o| o.machine_id == machine && o.is_default)
            .or_else(|| self.outputs.iter().find(|o| o.machine_id == machine))
            .map(|o| o.id.clone())
            .unwrap_or_default()
    }
    pub(crate) fn retry_after_ms(&self, route: &Route) -> Option<u64> {
        self.retry_after_at(route, std::time::Instant::now())
    }
    fn retry_after_at(&self, route: &Route, now: std::time::Instant) -> Option<u64> {
        if route.state == "paused"
            || self.sleeping.contains(&route.source_machine_id)
            || self.sleeping.contains(&route.destination_machine_id)
        {
            return None;
        }
        let local = self.retries.get(&route.id).map(|retry| retry.next);
        let peer = self.peer_retries.get(&route.id).copied();
        let remaining = local
            .into_iter()
            .chain(peer)
            .max()?
            .checked_duration_since(now)?;
        // Round up so a pending attempt never reports a misleading zero.
        (!remaining.is_zero()).then(|| remaining.as_nanos().div_ceil(1_000_000) as u64)
    }
    pub(crate) fn refresh_retry_countdowns(&mut self) {
        let now = std::time::Instant::now();
        let remaining: Vec<_> = self
            .routes
            .iter()
            .map(|r| self.retry_after_at(r, now))
            .collect();
        for (route, remaining) in self.routes.iter_mut().zip(remaining) {
            route.retry_after_ms = remaining;
        }
    }
}

/// Thread-safe media telemetry path, independent of slow controller/device work.
pub trait MediaLink: Send + Sync {
    fn reports(&self, peer: &str) -> Vec<MediaReport>;
    fn peer_alive(&self, _peer: &str) -> bool {
        false
    }
    fn accept(&self, peer: &str, reports: Vec<MediaReport>);
}
/// Engine owns audio, including capture-local mute and gap-free fallback.
/// Methods must be idempotent. start shares one capture per AppId across destinations.
/// stop/fallback MUST stop transmission and restore local playback even when returning
/// an error. Safety transitions are never rolled back by the controller.
/// Local control owns app volume/mute and restores the saved mute after stop.
pub trait Engine: Send {
    /// Optional early speaker preparation on authenticated Live routes.
    /// This never grants permission to capture or receive a stream.
    fn set_live_start(&mut self, _start: crate::live_start::Starter) {}
    fn warm_live_output(&mut self, _output: &str) {}
    fn nearby(&self) -> Option<crate::nearby::Media> {
        None
    }
    fn network(&self) -> Option<Network> {
        None
    }
    fn app_icon(&self, _app: &audio_types::AppInfo) -> Option<Vec<u8>> {
        None
    }
    fn media_link(&self) -> Option<std::sync::Arc<dyn MediaLink>> {
        None
    }

    fn backend_failed(&mut self) {}
    /// Only the daemon's explicitly isolated test-event source calls this seam.
    fn inject_send_stall(&mut self, _duration: std::time::Duration) {}
    fn destination_failed(&mut self, _route: &Route, _message: &str) {}
    fn retain_routes(&mut self, _ids: &[String]) {}
    fn private_apps(&mut self, _apps: &[AppId]) {}
    fn rebind_media(&mut self, _machine: &Machine) {}
    fn runtime_problem(&self) -> Option<String> {
        None
    }
    fn app_diagnostics(&self, _app_id: &str) -> Value {
        Value::Null
    }
    /// Receiver acknowledgements and device statistics travel only over the
    /// authenticated control session, never as unauthenticated UDP claims.
    fn media_reports(&self) -> Vec<MediaReport> {
        vec![]
    }
    fn accept_media_reports(&mut self, _peer: &str, _reports: &[MediaReport]) {}
    fn start(&mut self, route: &Route, destination: &Machine) -> Result<(), String>;
    /// Prepare receiver/playout for a peer-owned route targeting this machine.
    fn receive(&mut self, route: &Route, source: &Machine) -> Result<(), String>;
    /// One controller-owned plan per app, including all destinations. The real
    /// engine must retain a single capture and mixer for this plan's AppId.
    fn sync_app(
        &mut self,
        app: &App,
        destinations: &[(Route, Machine)],
    ) -> Vec<(String, Result<(), String>)> {
        let mixed = self.mix(app);
        destinations
            .iter()
            .map(|(route, machine)| {
                (
                    route.id.clone(),
                    mixed.clone().and_then(|_| self.start(route, machine)),
                )
            })
            .collect()
    }
    fn stop(&mut self, route: &Route) -> Result<(), String>;
    fn fallback(&mut self, route: &Route) -> Result<(), String>;
    /// Apply gain/mute in transmitted audio as well as the local mixer.
    fn mix(&mut self, app: &App) -> Result<(), String>;
    fn stats(&self, route: &Route) -> Stats;
    /// Engine reports media silence/loss here so fallback need not await heartbeat loss.
    fn media_healthy(&self, _route: &Route) -> bool {
        true
    }
    /// The engine knows whether a virtual destination feeds this capture. Process
    /// captures exclude our own playback; opposite machine directions are safe.
    fn would_feedback(&self, _app: &App, _output: &Output) -> bool {
        false
    }
    /// A default-output change is supervised here. Engines resample on rate mismatch
    /// and report resampling=true/bit_exact=false, never silently change the rate.
    fn default_output_changed(&mut self, _output: &Output) -> Result<(), String> {
        Ok(())
    }
    /// Linear peak meters for the current sampling window; silence in fake mode.
    fn app_levels(&self, _app_id: &str) -> [f32; 2] {
        [0.; 2]
    }
    fn output_levels(&self, _output_id: &str) -> [f32; 2] {
        [0.; 2]
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaReport {
    pub route_id: String,
    pub stream_id: u64,
    pub healthy: bool,
    pub stats: Stats,
}
#[derive(Default)]
pub struct FakeEngine;
impl Engine for FakeEngine {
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
            codec: "L24".into(),
            sample_rate: 48_000,
            channels: 2,
            path: "fake".into(),
            ceiling_ms: route.profile.ceiling_ms(),
            delay_ms: Some(0.),
            fallback_gap_ms: Some(0.),
            packets_sent: Some(0),
            dropouts: Some(0),
            resampling: Some(route.profile == Profile::Live),
            bit_exact: Some(route.profile != Profile::Live),
            ..Stats::default()
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceDestination {
    pub machine_id: String,
    #[serde(default)]
    pub output_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacesRequest {
    pub machine_id: String,
    pub app_id: String,
    pub home: bool,
    pub destinations: Vec<PlaceDestination>,
    #[serde(default)]
    pub profile: Option<Profile>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRequest {
    pub machine_id: String,
    pub app_id: String,
    pub destination_machine_id: String,
    #[serde(default)]
    pub output_id: Option<String>,
    #[serde(default)]
    pub profile: Option<Profile>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppRequest {
    pub machine_id: String,
    pub app_id: String,
    #[serde(default)]
    pub volume: Option<f32>,
    #[serde(default)]
    pub muted: Option<bool>,
    #[serde(default)]
    pub private: Option<bool>,
    #[serde(default)]
    pub profile: Option<Profile>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrouteRequest {
    pub machine_id: String,
    pub app_id: String,
    #[serde(default)]
    pub destination_machine_id: Option<String>,
    #[serde(default)]
    pub output_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mutation {
    pub path: String,
    pub body: Value,
}
impl Mutation {
    pub fn owner(&self) -> Option<&str> {
        self.body.get("machine_id").and_then(Value::as_str)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlError {
    pub status: u16,
    pub code: String,
    pub message: String,
}
impl ControlError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: "invalid_request".into(),
            message: message.into(),
        }
    }
    pub fn missing(message: impl Into<String>) -> Self {
        Self {
            status: 404,
            code: "not_found".into(),
            message: message.into(),
        }
    }
    pub fn engine(message: impl Into<String>) -> Self {
        let message = message.into();
        let message = if has_technical_detail(&message) {
            plain_error(&message).into()
        } else {
            message
        };
        Self {
            status: 500,
            code: "engine_error".into(),
            message,
        }
    }
}
pub(crate) type ControlResult<T> = std::result::Result<T, ControlError>;

#[derive(Clone, Debug, PartialEq)]
struct Retry {
    attempts: u32,
    next: std::time::Instant,
    healthy_since: Option<std::time::Instant>,
    reason: String,
}
impl Retry {
    fn failed(&mut self, now: std::time::Instant, reason: String) {
        if now < self.next && self.attempts > 0 {
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.next = now
            + std::time::Duration::from_secs(
                (5u64 << self.attempts.min(5).saturating_sub(1)).min(60),
            );
        self.healthy_since = None;
        self.reason = reason;
    }
    fn healthy(&mut self, now: std::time::Instant) {
        if now.duration_since(*self.healthy_since.get_or_insert(now))
            >= std::time::Duration::from_secs(60)
        {
            self.attempts = 0;
        }
    }
}
pub struct Controller {
    pub state: State,
    pub backend: std::sync::Arc<dyn Backend>,
    pub engine: Box<dyn Engine>,
}
impl Controller {
    /// Power transitions preserve intent and never count as route failures.
    /// Stop/restore completes before the service advertises sleep to peers.
    pub fn power(&mut self, machine: &str, sleeping: bool) -> ControlResult<()> {
        if sleeping {
            self.state.sleeping.insert(machine.into());
        } else {
            self.state.sleeping.remove(machine);
        }
        let routes: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| r.source_machine_id == machine || r.destination_machine_id == machine)
            .cloned()
            .collect();
        for route in &routes {
            self.state.retries.remove(&route.id);
            if sleeping {
                self.stop_home(route);
            }
        }
        for route in &mut self.state.routes {
            if routes.iter().any(|old| old.id == route.id) {
                route.state = "fallback".into();
                route.stats.stream_id = None;
                if !sleeping {
                    route.stats.events.push(Event {
                        time_ms: 0,
                        message: "Reconnected".into(),
                    });
                }
            }
        }
        self.reconcile()
    }
    /// Shared handler for injected and native inventory notifications.
    pub fn backend_event(&mut self, _event: audio_types::BackendEvent) -> ControlResult<()> {
        self.inventory()?;
        self.reconcile()
    }
    fn retry_failure(&mut self, route: &Route, reason: String) {
        if is_input(&route.app_id) {
            if let Some(input) = self.state.routes.iter_mut().find(|r| r.id == route.id) {
                input.state = "stopped".into();
            }
            return;
        }
        if self.state.sleeping.contains(&route.source_machine_id)
            || self.state.sleeping.contains(&route.destination_machine_id)
        {
            return;
        }
        let now = std::time::Instant::now();
        self.state
            .retries
            .entry(route.id.clone())
            .or_insert_with(|| Retry {
                attempts: 0,
                next: now,
                healthy_since: None,
                reason: String::new(),
            })
            .failed(now, plain_error(&reason).into());
    }
    pub(crate) fn retry_capture_now(&mut self) -> ControlResult<()> {
        self.state.retries.clear();
        self.reconcile()
    }
    fn retry_ready(&self, id: &str) -> bool {
        self.state
            .retries
            .get(id)
            .is_none_or(|retry| std::time::Instant::now() >= retry.next)
    }
    pub fn inventory(&mut self) -> ControlResult<()> {
        let id = self.state.this_machine_id.clone();
        if let Some(own) = self.state.machines.iter_mut().find(|m| m.is_self) {
            own.network = self.engine.network();
        }
        self.state
            .problems
            .retain(|p| p.code != "capture_permission");
        if let audio_types::Permission::Missing(_) = self.backend.capture_permission() {
            self.state.problems.push(Problem::new(
                "capture_permission",
                "Allow system audio recording in Privacy & Security to share sound.",
                None,
                Some(id.clone()),
            ));
        }
        let apps = self
            .backend
            .list_apps()
            .map_err(|e| ControlError::engine(e.to_string()))?
            .into_iter()
            .filter(|app| !crate::process::is_own_app(app) && !is_input(&app.id.0))
            .collect::<Vec<_>>();
        let outputs = self
            .backend
            .list_outputs()
            .map_err(|e| ControlError::engine(e.to_string()))?;
        self.state.inputs.retain(|i| i.machine_id != id);
        self.state.problems.retain(|p| p.code != "input_inventory");
        match self.backend.list_inputs() {
            Ok(inputs) => self
                .state
                .inputs
                .extend(inputs.into_iter().map(|i| Input::device(&id, i))),
            Err(_) => self.state.problems.push(Problem::new(
                "input_inventory",
                "Audio inputs are unavailable. Check the connected devices.",
                None,
                Some(id.clone()),
            )),
        }
        self.state.sort_inputs();
        self.remember_apps();
        {
            let mut icons = self.state.local_icons.0.lock().unwrap();
            icons
                .apps
                .retain(|id, _| apps.iter().any(|a| &a.id.0 == id));
            let ids: BTreeSet<_> = icons.apps.values().flatten().cloned().collect();
            icons.pngs.retain(|id, _| ids.contains(id));
        }
        let generations: BTreeMap<_, _> = apps
            .iter()
            .filter_map(|a| crate::process::generation(&a.id.0).map(|g| (a.id.0.clone(), g)))
            .collect();
        // Compare birth times as well as presence: PID reuse between two polls is
        // still a different process and cannot inherit capture or mixer ownership.
        let changed: BTreeSet<_> = self
            .state
            .pid_generations
            .iter()
            .filter(|(id, g)| generations.get(*id) != Some(*g))
            .map(|(id, _)| id.clone())
            .collect();
        // A pid identity ends with this process observation and gets no saved rules.
        let expired: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == id
                    && r.app_id.starts_with("pid:")
                    && (!apps.iter().any(|a| a.id.0 == r.app_id) || changed.contains(&r.app_id))
            })
            .cloned()
            .collect();
        for route in &expired {
            self.stop_home(route);
        }
        self.state
            .routes
            .retain(|r| !expired.iter().any(|old| old.id == r.id));
        self.state.pid_generations = generations;
        self.state.apps.retain(|a| {
            a.machine_id != id || (!changed.contains(&a.id) && apps.iter().any(|n| n.id.0 == a.id))
        });
        for app in apps {
            let icon_id = {
                let mut icons = self.state.local_icons.0.lock().unwrap();
                if !icons.apps.contains_key(&app.id.0) {
                    let id = self
                        .engine
                        .app_icon(&app)
                        .filter(|p| crate::icons::valid(p))
                        .map(|p| {
                            let id = crate::icons::id(&p);
                            icons.pngs.insert(id.clone(), std::sync::Arc::new(p));
                            id
                        });
                    icons.apps.insert(app.id.0.clone(), id);
                }
                icons.apps.get(&app.id.0).cloned().flatten()
            };
            let levels = self.engine.app_levels(&app.id.0);
            if let Some(old) = self
                .state
                .apps
                .iter_mut()
                .find(|a| a.machine_id == id && a.id == app.id.0)
            {
                old.icon_id = icon_id.clone();
                old.is_playing = app.is_playing;
                old.name = crate::process::display_name(&app);
                old.level_left = levels[0];
                old.level_right = levels[1];
            } else {
                let category = category_for(&app.id.0).to_string();
                let preference = self.state.app_preferences.get(&app.id.0).cloned();
                let mut app = App {
                    icon_id,
                    plays_home: true,
                    machine_id: id.clone(),
                    id: app.id.0.clone(),
                    name: crate::process::display_name(&app),
                    profile: if self.state.rules.profile_by_app {
                        category_profile(&category)
                    } else {
                        Profile::Listen
                    },
                    category,
                    volume: 1.,
                    muted: false,
                    private: false,
                    temporary: app.id.0.starts_with("pid:"),
                    is_playing: app.is_playing,
                    level_left: levels[0],
                    level_right: levels[1],
                };
                if let Some(p) = preference {
                    app.profile = p.profile;
                    app.volume = p.volume;
                    app.muted = p.muted;
                    app.private = p.private;
                }
                self.state.apps.push(app);
            }
        }
        let previous_default = self
            .state
            .outputs
            .iter()
            .find(|o| o.machine_id == id && o.is_default)
            .cloned();
        self.state.outputs.retain(|o| o.machine_id != id);
        self.state.outputs.extend(outputs.into_iter().map(|o| {
            let levels = self.engine.output_levels(&o.id.0);
            Output {
                machine_id: id.clone(),
                id: o.id.0,
                name: o.display_name,
                is_default: o.is_default,
                is_virtual: o.is_virtual,
                sample_rate: o.sample_rate,
                level_left: levels[0],
                level_right: levels[1],
            }
        }));
        if let Some(output) = self
            .state
            .outputs
            .iter()
            .find(|o| o.machine_id == id && o.is_default)
            .cloned()
        {
            if previous_default
                .as_ref()
                .is_none_or(|old| old.id != output.id || old.sample_rate != output.sample_rate)
            {
                if let Err(error) = self.engine.default_output_changed(&output) {
                    self.record_engine(error, None);
                }
            }
        }
        self.state
            .apps
            .sort_by(|a, b| (&a.machine_id, &a.id).cmp(&(&b.machine_id, &b.id)));
        self.state
            .outputs
            .sort_by(|a, b| (&a.machine_id, &a.id).cmp(&(&b.machine_id, &b.id)));
        Ok(())
    }
    fn remember_apps(&mut self) {
        for app in self
            .state
            .apps
            .iter()
            .filter(|a| a.machine_id == self.state.this_machine_id && !a.id.starts_with("pid:"))
        {
            self.state
                .app_preferences
                .insert(app.id.clone(), AppPreference::from(app));
        }
    }
    pub fn mutate(&mut self, mutation: &Mutation) -> ControlResult<()> {
        if matches!(mutation.path.as_str(), "app" | "route" | "places")
            && mutation.body["app_id"].as_str().is_some_and(is_input)
        {
            return Err(ControlError::invalid(
                "Choose the microphone in Inputs, not Apps.",
            ));
        }
        if mutation
            .owner()
            .is_some_and(|id| id != self.state.this_machine_id)
        {
            return Err(ControlError::invalid(
                "This app belongs to another computer.",
            ));
        }
        match mutation.path.as_str() {
            "input" => {
                self.change_input(serde_json::from_value(mutation.body.clone()).map_err(|_| {
                    ControlError::invalid(
                        "Choose an input and a specific remote output, or stop the input.",
                    )
                })?)
            }
            "places" => self.places(
                serde_json::from_value(mutation.body.clone())
                    .map_err(|_| ControlError::invalid("Choose an app and its outputs."))?,
            ),
            "route" => self.route(serde_json::from_value(mutation.body.clone()).map_err(|_| {
                ControlError::invalid("The request could not be read. Check its fields.")
            })?),
            "unroute" => {
                self.unroute(serde_json::from_value(mutation.body.clone()).map_err(|_| {
                    ControlError::invalid("The request could not be read. Check its fields.")
                })?)
            }
            "app" => self.app(serde_json::from_value(mutation.body.clone()).map_err(|_| {
                ControlError::invalid("The request could not be read. Check its fields.")
            })?),
            "rules" => {
                let mut next = serde_json::to_value(&self.state.rules).unwrap();
                patch(&mut next, &mutation.body)?;
                let rules: Rules = serde_json::from_value(next).map_err(|_| {
                    ControlError::invalid("The request could not be read. Check its fields.")
                })?;
                if !rules.feedback_guard {
                    return Err(ControlError::invalid(
                        "Feedback guard is always on so sound cannot loop.",
                    ));
                }
                if rules.ducking || rules.follow_me {
                    return Err(ControlError::invalid(
                        "Ducking and Follow me are not available yet.",
                    ));
                }
                self.state.rules = rules;
                Ok(())
            }
            "settings" => {
                let mut next = serde_json::to_value(&self.state.settings).unwrap();
                patch(&mut next, &mutation.body)?;
                let was_multiple = self.state.settings.allow_multiple_places;
                self.state.settings = serde_json::from_value(next).map_err(|_| {
                    ControlError::invalid("The request could not be read. Check its fields.")
                })?;
                if was_multiple && !self.state.settings.allow_multiple_places {
                    let apps: BTreeSet<_> = self
                        .state
                        .apps
                        .iter()
                        .filter(|a| a.machine_id == self.state.this_machine_id)
                        .map(|a| a.id.clone())
                        .chain(
                            self.state
                                .routes
                                .iter()
                                .filter(|r| {
                                    r.source_machine_id == self.state.this_machine_id
                                        && !is_input(&r.app_id)
                                })
                                .map(|r| r.app_id.clone()),
                        )
                        .collect();
                    for app in apps {
                        let keep = if self.state.home_last.contains(&app) {
                            None
                        } else {
                            self.state
                                .routes
                                .iter()
                                .filter(|r| {
                                    r.source_machine_id == self.state.this_machine_id
                                        && r.app_id == app
                                })
                                .max_by_key(|r| {
                                    self.state.place_order.get(&r.id).copied().unwrap_or(0)
                                })
                                .map(|r| r.id.clone())
                        };
                        self.keep_places(&app, keep.as_deref());
                        self.state.home_places.remove(&app);
                        self.state.home_last.remove(&app);
                    }
                }
                Ok(())
            }
            _ => Err(ControlError::missing("That action is not available.")),
        }?;
        self.reconcile()?;
        self.remember_apps();
        Ok(())
    }
    fn keep_places(&mut self, app: &str, keep: Option<&str>) {
        let removed: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == self.state.this_machine_id
                    && r.app_id == app
                    && Some(r.id.as_str()) != keep
            })
            .cloned()
            .collect();
        for route in &removed {
            self.stop_home(route);
        }
        self.state
            .routes
            .retain(|r| !removed.iter().any(|old| old.id == r.id));
    }
    fn places(&mut self, request: PlacesRequest) -> ControlResult<()> {
        if request.destinations.len() > MAX_ITEMS {
            return Err(ControlError::invalid("Choose fewer outputs."));
        }
        if !self
            .state
            .apps
            .iter()
            .any(|a| a.machine_id == request.machine_id && a.id == request.app_id)
        {
            return Err(ControlError::missing("This app is no longer available."));
        }
        if !self.state.settings.allow_multiple_places
            && request.destinations.len() + usize::from(request.home) > 1
        {
            return Err(ControlError {
                status: 400,
                code: "multiple_places_off".into(),
                message: "Turn on Allow more than one output per app to choose more than one."
                    .into(),
            });
        }
        // Validate the entire replacement against a detached model before stopping
        // anything. The fake engine performs no native capture or playback.
        let mut staged = Controller {
            state: self.state.clone(),
            backend: self.backend.clone(),
            engine: Box::new(FakeEngine),
        };
        staged.state.settings.allow_multiple_places = true;
        staged.state.rules.wake = false;
        staged
            .state
            .routes
            .retain(|r| r.source_machine_id != request.machine_id || r.app_id != request.app_id);
        let mut home = request.home;
        let previous_home = self
            .state
            .routes
            .iter()
            .find(|r| r.source_machine_id == request.machine_id && r.app_id == request.app_id)
            .cloned();
        for destination in request.destinations {
            let output = destination
                .output_id
                .clone()
                .unwrap_or_else(|| self.state.home_output(&destination.machine_id));
            let native = self
                .backend
                .app_output(&AppId(request.app_id.clone()))
                .map_err(|_| ControlError::engine("Could not read this app's original output."))?;
            let home_id = previous_home
                .as_ref()
                .and_then(|r| r.home_output_id.clone())
                .or_else(|| native.as_ref().map(|h| h.output.0.clone()));
            let follows = previous_home
                .as_ref()
                .map(|r| r.home_follows_default)
                .unwrap_or_else(|| native.as_ref().is_some_and(|h| h.follows_default));
            if destination.machine_id == request.machine_id
                && (home_id.as_ref() == Some(&output)
                    || follows && output == self.state.home_output(&request.machine_id))
            {
                home = true;
                continue;
            }
            let app = self
                .state
                .apps
                .iter()
                .find(|a| a.machine_id == request.machine_id && a.id == request.app_id)
                .unwrap();
            if self
                .state
                .outputs
                .iter()
                .find(|o| o.machine_id == destination.machine_id && o.id == output)
                .is_some_and(|o| self.engine.would_feedback(app, o))
            {
                return Err(ControlError::invalid(
                    "This output feeds a capture and would cause feedback.",
                ));
            }
            staged.route(RouteRequest {
                machine_id: request.machine_id.clone(),
                app_id: request.app_id.clone(),
                destination_machine_id: destination.machine_id,
                output_id: destination.output_id,
                profile: request.profile,
            })?;
        }
        let mut desired: Vec<_> = staged
            .state
            .routes
            .into_iter()
            .filter(|r| r.source_machine_id == request.machine_id && r.app_id == request.app_id)
            .collect();
        for route in &mut desired {
            if let Some(old) = self.state.routes.iter().find(|old| {
                old.source_machine_id == route.source_machine_id
                    && old.app_id == route.app_id
                    && old.destination_machine_id == route.destination_machine_id
                    && old.output_id == route.output_id
            }) {
                let profile = request.profile.unwrap_or(old.profile);
                *route = old.clone();
                route.profile = profile;
            } else if let Some(old) = &previous_home {
                route.home_output_id = old.home_output_id.clone();
                route.home_follows_default = old.home_follows_default;
            }
        }
        // Preserve addition order, regardless of the order of a client's full set.
        desired.sort_by_key(|r| {
            self.state
                .place_order
                .get(&r.id)
                .copied()
                .unwrap_or(u64::MAX)
        });
        let removed: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == request.machine_id
                    && r.app_id == request.app_id
                    && !desired.iter().any(|d| d.id == r.id)
            })
            .cloned()
            .collect();
        for route in &removed {
            self.stop_home(route);
        }
        let added = desired
            .iter()
            .any(|r| !self.state.routes.iter().any(|old| old.id == r.id));
        let had_home =
            self.state.home_places.contains(&request.app_id)
                || !self.state.routes.iter().any(|r| {
                    r.source_machine_id == request.machine_id && r.app_id == request.app_id
                });
        self.state
            .routes
            .retain(|r| r.source_machine_id != request.machine_id || r.app_id != request.app_id);
        if home && !had_home {
            self.state.home_last.insert(request.app_id.clone());
        }
        if !home || added && had_home {
            self.state.home_last.remove(&request.app_id);
        }
        if home {
            self.state.home_places.insert(request.app_id.clone());
        } else {
            self.state.home_places.remove(&request.app_id);
        }
        for route in &desired {
            if !self.state.place_order.contains_key(&route.id) {
                self.state.place_clock = self.state.place_clock.saturating_add(1);
                self.state
                    .place_order
                    .insert(route.id.clone(), self.state.place_clock);
            }
        }
        self.state.routes.extend(desired);
        if let Some(profile) = request.profile {
            if let Some(app) = self
                .state
                .apps
                .iter_mut()
                .find(|a| a.machine_id == request.machine_id && a.id == request.app_id)
            {
                app.profile = profile;
            }
        }
        self.state.locally_confirmed_apps.insert(request.app_id);
        Ok(())
    }
    fn route(&mut self, request: RouteRequest) -> ControlResult<()> {
        let app = self
            .state
            .apps
            .iter()
            .find(|a| a.machine_id == request.machine_id && a.id == request.app_id)
            .ok_or_else(|| ControlError::missing("This app is no longer available."))?
            .clone();
        if is_own_playback(&app.id) {
            return Err(ControlError::invalid(
                "Our own playback cannot be captured because that would cause feedback.",
            ));
        }
        if app.id.starts_with("pid:")
            && self
                .state
                .pid_generations
                .get(&app.id)
                .is_none_or(|g| crate::process::generation(&app.id).as_ref() != Some(g))
        {
            return Err(ControlError::invalid("This temporary process ended or its identity cannot be verified. Choose the running app again."));
        }
        let remote = request.machine_id != request.destination_machine_id;
        if remote && app.private {
            return Err(ControlError::invalid(format!(
                "{} is private and must stay on this computer.",
                app.name
            )));
        }
        let destination = self
            .state
            .machines
            .iter()
            .find(|m| m.id == request.destination_machine_id)
            .ok_or_else(|| ControlError::missing("This computer is no longer available."))?
            .clone();
        let follow_default_output = request.output_id.is_none();
        let output_id = request
            .output_id
            .unwrap_or_else(|| self.state.home_output(&destination.id));
        if !self
            .state
            .outputs
            .iter()
            .any(|o| o.machine_id == destination.id && o.id == output_id)
        {
            return Err(ControlError::missing(
                "This output is no longer available. Connect the computer first.",
            ));
        }
        // Preserve the first home across destination changes and fan-out.
        let previous = self
            .state
            .routes
            .iter()
            .find(|r| r.source_machine_id == app.machine_id && r.app_id == app.id);
        let (home_output_id, home_follows_default) = if let Some(route) = previous {
            (route.home_output_id.clone(), route.home_follows_default)
        } else if app.machine_id == self.state.this_machine_id {
            let home = self
                .backend
                .app_output(&AppId(app.id.clone()))
                .map_err(|e| ControlError::engine(e.to_string()))?;
            (
                home.as_ref().map(|h| h.output.0.clone()),
                home.is_some_and(|h| h.follows_default),
            )
        } else {
            (None, false)
        };
        if destination.id == app.machine_id
            && (home_output_id.as_ref() == Some(&output_id)
                || (home_follows_default && output_id == self.state.home_output(&app.machine_id)))
        {
            if self.state.settings.allow_multiple_places
                && self
                    .state
                    .routes
                    .iter()
                    .any(|r| r.source_machine_id == app.machine_id && r.app_id == app.id)
            {
                self.state.home_places.insert(app.id.clone());
                self.state.home_last.insert(app.id.clone());
                return Ok(());
            }
            return self.unroute(UnrouteRequest {
                machine_id: app.machine_id,
                app_id: app.id,
                destination_machine_id: None,
                output_id: None,
            });
        }
        if self
            .state
            .outputs
            .iter()
            .find(|o| o.machine_id == destination.id && o.id == output_id)
            .is_some_and(|o| self.engine.would_feedback(&app, o))
        {
            return Err(ControlError::invalid(
                "This output feeds a capture and would cause feedback.",
            ));
        }
        if !self.state.settings.allow_multiple_places {
            let keep = self
                .state
                .routes
                .iter()
                .find(|r| {
                    r.source_machine_id == app.machine_id
                        && r.app_id == app.id
                        && r.destination_machine_id == destination.id
                        && r.output_id == output_id
                })
                .map(|r| r.id.clone());
            self.keep_places(&app.id, keep.as_deref());
            self.state.home_places.remove(&app.id);
        }
        self.state.home_last.remove(&app.id);
        self.state.locally_confirmed_apps.insert(app.id.clone());
        let profile = request.profile.unwrap_or(app.profile);
        if let Some(profile) = request.profile {
            self.state
                .apps
                .iter_mut()
                .find(|a| a.machine_id == app.machine_id && a.id == app.id)
                .unwrap()
                .profile = profile;
            for route in self
                .state
                .routes
                .iter_mut()
                .filter(|r| r.source_machine_id == app.machine_id && r.app_id == app.id)
            {
                route.profile = profile;
            }
        }
        if let Some(route) = self.state.routes.iter_mut().find(|r| {
            r.source_machine_id == app.machine_id
                && r.app_id == app.id
                && r.destination_machine_id == destination.id
                && r.output_id == output_id
        }) {
            route.profile = profile;
            return Ok(());
        }
        let route = Route {
            id: crate::storage::random_hex().map_err(ControlError::engine)?,
            source_machine_id: app.machine_id,
            app_id: app.id.clone(),
            destination_machine_id: destination.id.clone(),
            output_id: output_id.clone(),
            profile,
            follow_default_output,
            home_output_id,
            home_follows_default,
            process_generation: self.state.pid_generations.get(&app.id).copied(),
            state: "new".into(),
            retry_after_ms: None,
            effective_machine_id: destination.id.clone(),
            effective_output_id: output_id,
            stats: Stats::default(),
            problems: vec![],
        };
        if remote && (!destination.online || !destination.connected) && self.state.rules.wake {
            if let Some(mac) = &destination.mac_address {
                if let Some(own) = self.state.machines.iter().find(|m| m.is_self) {
                    let wake = crate::peer::wake_to(
                        mac,
                        destination
                            .address
                            .parse()
                            .map_err(|_| ControlError::invalid("The peer address is invalid."))?,
                        own.address
                            .parse()
                            .map_err(|_| ControlError::invalid("The local address is invalid."))?,
                    );
                    self.state.problems.push(Problem::new("wake",wake.err().unwrap_or_else(|| "Sent a wake request. A Wi-Fi PC may not wake; wake it by hand if it stays unavailable.".into()),None,Some(destination.id.clone())));
                }
            }
        }
        self.state.place_clock = self.state.place_clock.saturating_add(1);
        self.state
            .place_order
            .insert(route.id.clone(), self.state.place_clock);
        self.state.routes.push(route);
        Ok(())
    }
    fn unroute(&mut self, request: UnrouteRequest) -> ControlResult<()> {
        let selected: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == request.machine_id
                    && r.app_id == request.app_id
                    && request
                        .destination_machine_id
                        .as_ref()
                        .is_none_or(|m| m == &r.destination_machine_id)
                    && request.output_id.as_ref().is_none_or(|o| o == &r.output_id)
            })
            .cloned()
            .collect();
        for route in &selected {
            self.stop_home(route);
        }
        self.state
            .routes
            .retain(|r| !selected.iter().any(|s| s.id == r.id));
        if !self.state.routes.iter().any(|r| {
            r.source_machine_id == request.machine_id
                && r.app_id == request.app_id
                && r.state == "active"
                && r.destination_machine_id != request.machine_id
        }) {
            if let Some(app) = self
                .state
                .apps
                .iter()
                .find(|a| a.machine_id == request.machine_id && a.id == request.app_id)
            {
                self.backend
                    .set_app_muted(&AppId(app.id.clone()), app.muted)
                    .map_err(|e| ControlError::engine(e.to_string()))?;
            }
        }
        Ok(())
    }
    fn app(&mut self, request: AppRequest) -> ControlResult<()> {
        let index = self
            .state
            .apps
            .iter()
            .position(|a| a.machine_id == request.machine_id && a.id == request.app_id)
            .ok_or_else(|| ControlError::missing("This app is no longer available."))?;
        if request
            .volume
            .is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err(ControlError::invalid("Volume must be between 0 and 1."));
        }
        if let Some(private) = request.private {
            self.state
                .locally_confirmed_apps
                .insert(request.app_id.clone());
            self.state.apps[index].private = private;
            self.remember_apps();
        }
        if request.private == Some(true) {
            let selected: Vec<_> = self
                .state
                .routes
                .iter()
                .filter(|r| {
                    r.source_machine_id == request.machine_id
                        && r.app_id == request.app_id
                        && r.destination_machine_id != request.machine_id
                })
                .cloned()
                .collect();
            for route in &selected {
                self.stop_home(route);
            }
            self.state
                .routes
                .retain(|r| !selected.iter().any(|old| old.id == r.id));
        }
        if let Some(volume) = request.volume {
            self.backend
                .set_app_volume(&AppId(request.app_id.clone()), volume)
                .map_err(|e| ControlError::engine(e.to_string()))?;
            self.state.apps[index].volume = volume;
        }
        if let Some(muted) = request.muted {
            self.backend
                .set_app_muted(&AppId(request.app_id.clone()), muted)
                .map_err(|e| ControlError::engine(e.to_string()))?;
            self.state.apps[index].muted = muted;
        }
        if let Some(private) = request.private {
            self.state.apps[index].private = private;
        }
        if let Some(profile) = request.profile {
            self.state.apps[index].profile = profile;
            for route in &mut self.state.routes {
                if route.source_machine_id == request.machine_id && route.app_id == request.app_id {
                    route.profile = profile;
                }
            }
        }
        Ok(())
    }
    fn describe_error(&self, error: &str, route_id: Option<&str>) -> String {
        let app = route_id
            .and_then(|id| self.state.routes.iter().find(|r| r.id == id))
            .and_then(|r| {
                self.state
                    .apps
                    .iter()
                    .find(|a| a.machine_id == r.source_machine_id && a.id == r.app_id)
            });
        let name = app.map(|a| a.name.as_str()).unwrap_or("Sound");
        format!("{name}: {}", plain_error(error))
    }
    fn record_engine(&mut self, error: String, route_id: Option<String>) {
        let error = self.describe_error(&error, route_id.as_deref());
        self.state
            .problems
            .push(Problem::new("engine_error", error, route_id, None));
    }
    pub(crate) fn disconnect_nearby(&mut self, id: &str, forget: bool) -> ControlResult<()> {
        if !crate::nearby::is_peer(id) {
            return Ok(());
        }
        let remove = |r: &Route| {
            r.source_machine_id == id
                || (r.destination_machine_id == id && (forget || is_input(&r.app_id)))
        };
        for route in self
            .state
            .routes
            .iter()
            .filter(|r| remove(r))
            .cloned()
            .collect::<Vec<_>>()
        {
            self.stop_home(&route);
        }
        self.state.routes.retain(|r| !remove(r));
        self.state.input_receivers.remove(id);
        self.state
            .input_feeds
            .retain(|f| f.output.machine_id != id && f.source_machine_id != id);
        self.state.inputs.retain(|i| i.machine_id != id);
        self.state.apps.retain(|a| a.machine_id != id);
        self.state.outputs.retain(|o| o.machine_id != id);
        self.state.sleeping.remove(id);
        self.state
            .problems
            .retain(|p| p.machine_id.as_deref() != Some(id));
        if forget {
            self.state.machines.retain(|m| m.id != id);
        } else if let Some(m) = self.state.machines.iter_mut().find(|m| m.id == id) {
            m.connected = false;
            m.online = false;
            m.media_available = None;
        }
        self.reconcile()
    }
    fn stop_home(&mut self, route: &Route) {
        if let Err(error) = self.engine.stop(route) {
            self.record_engine(error, Some(route.id.clone()));
        }
        if route.source_machine_id == self.state.this_machine_id && !is_input(&route.app_id) {
            let muted = self
                .state
                .apps
                .iter()
                .find(|a| a.machine_id == route.source_machine_id && a.id == route.app_id)
                .is_some_and(|a| a.muted);
            if let Err(error) = self
                .backend
                .set_app_muted(&AppId(route.app_id.clone()), muted)
            {
                self.record_engine(error.to_string(), Some(route.id.clone()));
            }
        }
    }
    /// Peer requests never change Private, even if forwarded by another local surface.
    pub fn mutate_peer(&mut self, mutation: &Mutation) -> ControlResult<()> {
        if mutation.path == "input" {
            return Err(ControlError::invalid("Start inputs on their own computer."));
        }
        if mutation.path == "forget-peer" {
            return Err(ControlError::invalid(
                "Trusted daemon keys can only be reset locally.",
            ));
        }
        if matches!(mutation.path.as_str(), "route" | "places")
            && self.state.sharing_confirmation_required
            && !mutation.body["app_id"]
                .as_str()
                .is_some_and(|id| self.state.locally_confirmed_apps.contains(id))
        {
            return Err(ControlError::invalid("After an interrupted shutdown, confirm this app's sharing on its own computer first."));
        }
        if mutation.path == "app" && mutation.body.get("private").is_some() {
            return Err(ControlError::invalid(
                "Private can only be changed on the app's own computer.",
            ));
        }
        self.mutate(mutation)
    }
    pub fn reconcile(&mut self) -> ControlResult<()> {
        let own = self.state.this_machine_id.clone();
        let private: Vec<_> = self
            .state
            .app_preferences
            .iter()
            .filter(|(_, p)| p.private)
            .map(|(id, _)| AppId(id.clone()))
            .chain(
                self.state
                    .apps
                    .iter()
                    .filter(|a| a.machine_id == own && a.private)
                    .map(|a| AppId(a.id.clone())),
            )
            .collect();
        self.engine.private_apps(&private);
        let local_media = self.engine.runtime_problem().is_none();
        self.state
            .problems
            .retain(|p| p.code != "media_unavailable");
        for machine in &mut self.state.machines {
            if machine.is_self {
                machine.media_available = machine.online.then_some(local_media);
            } else if !machine.connected {
                // Health belongs to one authenticated control session.
                machine.media_available = None;
                machine.console_locked = false;
            }
            if machine.media_available == Some(false) {
                self.state.problems.push(Problem::new(
                    "media_unavailable",
                    format!(
                        "The audio connection on {} is unavailable. Retrying automatically.",
                        machine.name
                    ),
                    None,
                    Some(machine.id.clone()),
                ));
            }
        }
        for error in self.backend.take_errors() {
            match error {
                audio_types::BackendError::Notice(mut message) => {
                    // Translate the legacy backend notice before inserting app names.
                    message = message.replace(
                        "Route individual apps to silence them here.",
                        "Route individual apps to silence them on this PC.",
                    );
                    let named = self
                        .state
                        .apps
                        .iter()
                        .find(|a| message.contains(&a.id) || message.contains(&a.name));
                    if let Some(app) = named {
                        if !app.is_playing
                            && !self.state.routes.iter().any(|r| {
                                r.source_machine_id == app.machine_id && r.app_id == app.id
                            })
                        {
                            continue;
                        }
                    } else if message
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| word.matches('.').count() >= 2)
                    {
                        continue;
                    }
                    for app in &self.state.apps {
                        message = message.replace(&app.id, &app.name);
                    }
                    if has_technical_detail(&message) {
                        message = plain_error(&message).into();
                    }
                    self.state.problems.push(Problem::new(
                        "backend_notice",
                        message,
                        None,
                        Some(own.clone()),
                    ));
                }
                error => {
                    // Unplug is supervised migration under M1, not R2 failure,
                    // once inventory identifies a usable replacement default.
                    let missing_output = match &error {
                        audio_types::BackendError::Output(id, _)
                        | audio_types::BackendError::OutputNotFound(id) => Some(id),
                        _ => None,
                    };
                    if missing_output.is_some_and(|id| {
                        !self
                            .state
                            .outputs
                            .iter()
                            .any(|o| o.machine_id == own && o.id == id.0)
                            && self
                                .state
                                .outputs
                                .iter()
                                .any(|o| o.machine_id == own && o.is_default)
                    }) {
                        continue;
                    }
                    let affected: Vec<_> = self
                        .state
                        .routes
                        .iter()
                        .filter(|route| match &error {
                            audio_types::BackendError::App(app, _)
                            | audio_types::BackendError::AppNotFound(app) => {
                                route.source_machine_id == own && route.app_id == app.0
                            }
                            audio_types::BackendError::Output(output, _)
                            | audio_types::BackendError::OutputNotFound(output) => {
                                route.destination_machine_id == own
                                    && (route.output_id == output.0
                                        || route.effective_output_id == output.0)
                            }
                            _ => {
                                route.source_machine_id == own
                                    || route.destination_machine_id == own
                            }
                        })
                        .cloned()
                        .collect();
                    for route in affected {
                        self.retry_failure(&route, error.to_string());
                        self.stop_home(&route);
                        self.engine.destination_failed(&route, &error.to_string());
                        self.record_engine(error.to_string(), Some(route.id.clone()));
                    }
                }
            }
        }
        self.state
            .problems
            .retain(|p| p.route_id.is_none() || p.code == "engine_error");
        if let Some(machine) = self.state.machines.iter_mut().find(|m| m.is_self) {
            machine.enabled = self.state.settings.enabled;
        }
        // Inputs have no home, auto-retry or saved intent. They can only be
        // opened by the explicit local Send action, never by reconciliation.
        self.supervise_inputs();
        let expired: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == own
                    && r.app_id.starts_with("pid:")
                    && (r.process_generation.is_none()
                        || crate::process::generation(&r.app_id) != r.process_generation)
            })
            .cloned()
            .collect();
        for route in &expired {
            self.stop_home(route);
        }
        self.state
            .routes
            .retain(|r| !expired.iter().any(|old| old.id == r.id));
        // Covers recovered routes and a followed default changing back home.
        let returned: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == own
                    && r.destination_machine_id == own
                    && (r.home_output_id.as_ref() == Some(&r.output_id)
                        || (r.home_follows_default
                            && (r.follow_default_output
                                || r.output_id == self.state.home_output(&own))))
            })
            .map(|r| r.app_id.clone())
            .collect();
        for app_id in returned {
            self.unroute(UnrouteRequest {
                machine_id: own.clone(),
                app_id,
                destination_machine_id: None,
                output_id: None,
            })?;
        }
        for index in 0..self.state.routes.len() {
            let mut next = self.state.routes[index].clone();
            next.problems.clear();
            let source_local = next.source_machine_id == own;
            let input = is_input(&next.app_id);
            if source_local && input {
                self.state.routes[index].problems.clear();
                continue;
            }
            let app = self
                .state
                .apps
                .iter()
                .find(|a| a.machine_id == next.source_machine_id && a.id == next.app_id)
                .cloned();
            let destination = self
                .state
                .machines
                .iter()
                .find(|m| m.id == next.destination_machine_id)
                .cloned();
            if next.follow_default_output && !input {
                next.output_id = self.state.home_output(&next.destination_machine_id);
            }
            let feed = input && is_input_feed(&next.output_id);
            let preferred = if feed {
                self.state.input_feed(
                    &next.source_machine_id,
                    &next.destination_machine_id,
                    &next.output_id,
                )
            } else {
                self.state
                    .outputs
                    .iter()
                    .find(|o| o.machine_id == next.destination_machine_id && o.id == next.output_id)
            };
            let preferred_present = preferred.is_some();
            // Never redirect microphone audio to another speaker, even in
            // the interval before the sender learns about an unplug.
            let playing_output = if preferred_present || input {
                next.output_id.clone()
            } else {
                self.state.home_output(&next.destination_machine_id)
            };
            if !preferred_present && input {
                next.problems.push(Problem::new(
                    "input_output_lost",
                    "The chosen output disconnected. Input playback stopped.",
                    Some(next.id.clone()),
                    Some(next.destination_machine_id.clone()),
                ));
            } else if !preferred_present {
                next.problems.push(Problem::new("output_changed",
                    "The selected output is unavailable; playing on this computer's default output until it returns.",
                    Some(next.id.clone()), Some(next.destination_machine_id.clone())));
            }
            let output = preferred
                .or_else(|| {
                    self.state.outputs.iter().find(|o| {
                        !input
                            && o.machine_id == next.destination_machine_id
                            && o.id == playing_output
                    })
                })
                .cloned();
            // A separately approved, encrypted local session does not depend
            // on a working Tailscale interface. It must be live in the engine,
            // not merely named by an incoming inventory.
            let remote_id = if source_local {
                &next.destination_machine_id
            } else {
                &next.source_machine_id
            };
            let nearby = crate::nearby::is_peer(remote_id)
                && self
                    .engine
                    .nearby()
                    .is_some_and(|link| link.paired(remote_id));
            let own_online = nearby
                || (source_local && next.destination_machine_id == own)
                || self.state.machines.iter().any(|m| m.is_self && m.online);
            let sleeping = self.state.sleeping.contains(&own)
                || self.state.sleeping.contains(&next.source_machine_id)
                || self.state.sleeping.contains(&next.destination_machine_id);
            let mut runtime = next.clone();
            runtime.output_id = playing_output.clone();
            next.effective_output_id = playing_output.clone();
            let private = app.as_ref().is_some_and(|a| a.private)
                && next.destination_machine_id != next.source_machine_id;
            let feedback = app
                .as_ref()
                .zip(output.as_ref())
                .is_some_and(|(a, o)| self.engine.would_feedback(a, o))
                || is_own_playback(&next.app_id);
            let remote = next.source_machine_id != next.destination_machine_id;
            let media_down = remote
                && self.state.machines.iter().any(|m| {
                    !(nearby && m.is_self)
                        && (m.id == next.source_machine_id || m.id == next.destination_machine_id)
                        && m.media_available == Some(false)
                });
            let healthy = sleeping || !source_local || self.engine.media_healthy(&runtime);
            if source_local && !healthy && next.state == "active" {
                self.retry_failure(
                    &next,
                    "The destination stopped receiving sound; sharing will retry shortly.".into(),
                );
            }
            if !source_local {
                if next.destination_machine_id == own {
                    let source = self
                        .state
                        .machines
                        .iter()
                        .find(|m| m.id == next.source_machine_id)
                        .cloned();
                    let input_allowed = !input
                        || (source
                            .as_ref()
                            .is_some_and(|m| m.connected && !m.console_locked)
                            && destination.as_ref().is_some_and(|m| !m.console_locked)
                            && !next.follow_default_output
                            && (!feed
                                || !self.state.routes.iter().any(|r| {
                                    r.id != next.id
                                        && r.destination_machine_id == own
                                        && r.output_id == next.output_id
                                }))
                            && self.state.inputs.iter().any(|i| {
                                i.machine_id == next.source_machine_id && i.id == next.app_id
                            }));
                    let result = if !sleeping
                        && input_allowed
                        && !media_down
                        && own_online
                        && self.retry_ready(&next.id)
                        && next.state == "active"
                        && !private
                        && !feedback
                        && healthy
                        && output.is_some()
                        && self.state.settings.enabled
                        && source.as_ref().is_some_and(|m| {
                            m.online
                                && (m.connected
                                    || self
                                        .engine
                                        .media_link()
                                        .is_some_and(|media| media.peer_alive(&m.id)))
                        }) {
                        self.engine.receive(&runtime, source.as_ref().unwrap())
                    } else {
                        if input && next.state == "active" {
                            self.engine.destination_failed(&next, "Input playback stopped. Check the selected output and both computers.");
                        }
                        self.engine.stop(&next)
                    };
                    if let Err(error) = result {
                        self.retry_failure(&next, error.clone());
                        self.engine.destination_failed(&next, &error);
                        self.record_engine(error, Some(next.id.clone()));
                    }
                }
                self.state.routes[index] = next;
                continue;
            }
            let confirmed = !self.state.sharing_confirmation_required
                || self.state.locally_confirmed_apps.contains(&next.app_id)
                || next.destination_machine_id == own;
            let available = !sleeping
                && !media_down
                && own_online
                && self.retry_ready(&next.id)
                && confirmed
                && app.is_some()
                && !private
                && !feedback
                && healthy
                && output.is_some()
                && destination.as_ref().is_some_and(|m| {
                    (m.online || m.is_self)
                        && m.enabled
                        && (m.id == own
                            || m.connected
                            || self
                                .engine
                                .media_link()
                                .is_some_and(|media| media.peer_alive(&m.id)))
                });
            if next.state == "active"
                && !available
                && !media_down
                && confirmed
                && !private
                && !feedback
                && self.state.settings.enabled
            {
                self.retry_failure(
                    &next,
                    "The destination is unavailable; local playback was restored.".into(),
                );
            }
            next.state = if !self.state.settings.enabled {
                "paused"
            } else if available {
                "active"
            } else if private || (app.is_some() && self.state.rules.fallback_home) {
                "fallback"
            } else {
                "unavailable"
            }
            .into();
            if next.state == "active" {
                if let Some(retry) = self.state.retries.get_mut(&next.id) {
                    retry.healthy(std::time::Instant::now());
                }
                next.effective_machine_id = next.destination_machine_id.clone();
                next.effective_output_id = playing_output;
            }
            if next.state != "active" {
                if let Some(retry) = self.state.retries.get_mut(&next.id) {
                    retry.healthy_since = None;
                    if std::time::Instant::now() < retry.next {
                        next.problems.push(Problem::new(
                            "retry_backoff",
                            format!("{} Sharing will retry automatically.", retry.reason),
                            Some(next.id.clone()),
                            Some(next.destination_machine_id.clone()),
                        ));
                    }
                }
                if !confirmed {
                    next.problems.push(Problem::new("sharing_confirmation", "After an interrupted shutdown, confirm this app's sharing on this computer before it can be sent to another computer.",Some(next.id.clone()),None));
                }
                // Always attempt safety actions, even after another route/engine fails.
                self.stop_home(&next);
                if next.state != "unavailable" {
                    next.effective_machine_id = own.clone();
                    next.effective_output_id = self.state.home_output(&own);
                    if let Err(error) = self.engine.fallback(&next) {
                        self.record_engine(error, Some(next.id.clone()));
                    }
                } else {
                    next.effective_machine_id.clear();
                    next.effective_output_id.clear();
                }
                next.problems.push(Problem::new(
                    if private {
                        "private"
                    } else if media_down {
                        "route_media_unavailable"
                    } else {
                        "peer_unavailable"
                    },
                    if private {
                        "This app is private and stays on its original output."
                    } else if media_down {
                        "Sharing will resume when the audio connection is available."
                    } else if self.state.machines.iter().any(|m|m.is_self && m.platform=="windows") && next.app_id!="test:music" {
                        "The destination is unavailable. The local playback preference was restored; reopen this app's audio if it has not returned."
                    } else {
                        "The destination is unavailable; sound is playing on the original output."
                    },
                    Some(next.id.clone()),
                    Some(next.destination_machine_id.clone()),
                ));
            }
            self.state.routes[index] = next;
        }
        // Ownership is keyed by app, not route; the engine sees fan-out as one
        // capture/mixer plan and can transfer it without double capture.
        let mut plans: BTreeMap<String, Vec<(Route, Machine)>> = BTreeMap::new();
        for route in
            self.state.routes.iter().filter(|r| {
                r.source_machine_id == own && r.state == "active" && !is_input(&r.app_id)
            })
        {
            if let Some(machine) = self
                .state
                .machines
                .iter()
                .find(|m| m.id == route.destination_machine_id)
            {
                plans.entry(route.app_id.clone()).or_default().push((
                    {
                        let mut runtime = route.clone();
                        runtime.output_id = route.effective_output_id.clone();
                        runtime
                    },
                    machine.clone(),
                ));
            }
        }
        for app in self.state.apps.iter_mut().filter(|a| a.machine_id == own) {
            app.plays_home =
                self.state.home_places.contains(&app.id) || !plans.contains_key(&app.id);
        }
        for (app_id, destinations) in plans {
            let Some(app) = self
                .state
                .apps
                .iter()
                .find(|a| a.machine_id == own && a.id == app_id)
                .cloned()
            else {
                continue;
            };
            // Final privacy and process check immediately before media starts.
            if app.private
                && destinations
                    .iter()
                    .any(|(r, _)| r.destination_machine_id != own)
            {
                continue;
            }
            if app.id.starts_with("pid:")
                && destinations.iter().any(|(r, _)| {
                    r.process_generation.is_none()
                        || crate::process::generation(&r.app_id) != r.process_generation
                })
            {
                for (route, _) in &destinations {
                    self.stop_home(route);
                }
                self.state
                    .routes
                    .retain(|r| !destinations.iter().any(|(old, _)| old.id == r.id));
                continue;
            }
            for (id, result) in self.engine.sync_app(&app, &destinations) {
                if let Err(error) = result {
                    if let Some(index) = self
                        .state
                        .routes
                        .iter()
                        .position(|r| r.id == id && r.source_machine_id == own)
                    {
                        let mut route = self.state.routes[index].clone();
                        self.retry_failure(&route, error.clone());
                        route.state = "fallback".into();
                        route.effective_machine_id = own.clone();
                        route.effective_output_id = self.state.home_output(&own);
                        self.stop_home(&route);
                        if let Err(error) = self.engine.fallback(&route) {
                            self.record_engine(error, Some(id.clone()));
                        }
                        route.problems.push(Problem::new(
                            "engine_error",
                            self.describe_error(&error, Some(&id)),
                            Some(id),
                            None,
                        ));
                        self.state.routes[index] = route;
                    }
                }
            }
        }
        for index in 0..self.state.routes.len() {
            let mut next = self.state.routes[index].clone();
            if next.source_machine_id != own && next.destination_machine_id != own {
                continue;
            }
            next.stats = self.engine.stats(&next);
            next.stats.ceiling_ms = next.profile.ceiling_ms();
            next.stats.media_port = self
                .state
                .machines
                .iter()
                .find(|m| m.id == next.destination_machine_id)
                .map(|m| m.media_port);
            if self
                .state
                .outputs
                .iter()
                .find(|o| {
                    o.machine_id == next.destination_machine_id && o.id == next.effective_output_id
                })
                .is_some_and(|o| {
                    next.stats.sample_rate > 0 && o.sample_rate != next.stats.sample_rate
                })
            {
                next.stats.resampling = Some(true);
                next.stats.bit_exact = Some(false);
                next.stats.not_bit_exact = true;
            }
            next.stats.sanitize();
            if next.state == "active" {
                if let Some(destination) = self
                    .state
                    .machines
                    .iter()
                    .find(|m| m.id == next.destination_machine_id && m.console_locked)
                {
                    next.problems.push(Problem::new(
                        "console_locked",
                        format!("{} is locked or waiting for sign-in. If you can't hear sound, unlock it or sign in.", destination.name),
                        Some(next.id.clone()),
                        Some(destination.id.clone()),
                    ));
                }
            }
            next.problems.extend(stats_problems(&next));
            if next.state == "active" {
                let app = self
                    .state
                    .apps
                    .iter()
                    .find(|a| a.machine_id == next.source_machine_id && a.id == next.app_id)
                    .map(|a| a.name.as_str())
                    .unwrap_or(&next.app_id);
                // A move between this machine's outputs names the output, not the machine.
                let destination = if next.source_machine_id == next.destination_machine_id {
                    self.state
                        .outputs
                        .iter()
                        .find(|o| {
                            o.machine_id == next.destination_machine_id
                                && o.id == next.effective_output_id
                        })
                        .map(|o| o.name.as_str())
                        .unwrap_or(&next.effective_output_id)
                } else {
                    self.state
                        .machines
                        .iter()
                        .find(|m| m.id == next.destination_machine_id)
                        .map(|m| m.name.as_str())
                        .unwrap_or(&next.destination_machine_id)
                };
                if let Some(names) = next.stats.backend["replayed_here"].as_array() {
                    for name in names.iter().filter_map(serde_json::Value::as_str) {
                        next.problems.push(Problem::new("replayed_here",
                            format!("{name} is also playing {app} on this computer. To hear {app} only on {destination}, {name} has to leave it out."),
                            Some(next.id.clone()), Some(next.source_machine_id.clone())));
                    }
                }
            }
            self.state.routes[index] = next;
        }
        for route in &mut self.state.routes {
            let present = route.state == "active"
                || self
                    .state
                    .apps
                    .iter()
                    .any(|a| a.machine_id == route.source_machine_id && a.id == route.app_id);
            if !present || route.state == "paused" {
                route.problems.clear();
            }
        }
        self.state.problems.retain(|p| {
            p.route_id.as_ref().is_none_or(|id| {
                self.state.routes.iter().any(|r| {
                    &r.id == id
                        && (r.state == "active"
                            || self
                                .state
                                .apps
                                .iter()
                                .any(|a| a.machine_id == r.source_machine_id && a.id == r.app_id))
                })
            })
        });
        self.state.problems.extend(
            self.state
                .routes
                .iter()
                .flat_map(|r| r.problems.clone())
                .filter(|p| !matches!(p.code.as_str(), "not_bit_exact" | "forced_correction")),
        );
        let mut seen = BTreeSet::new();
        self.state.problems.retain(|p| {
            seen.insert((
                p.code.clone(),
                p.message.clone(),
                p.route_id
                    .as_ref()
                    .and_then(|id| self.state.routes.iter().find(|r| &r.id == id))
                    .map(|r| (r.source_machine_id.clone(), r.app_id.clone())),
                if p.route_id.is_some() {
                    None
                } else {
                    p.machine_id.clone()
                },
            ))
        });
        self.state.problems.truncate(256);
        let ids: Vec<_> = self.state.routes.iter().map(|r| r.id.clone()).collect();
        self.state.place_order.retain(|id, _| ids.contains(id));
        self.state.retries.retain(|id, _| ids.contains(id));
        self.state.peer_retries.retain(|id, _| ids.contains(id));
        self.state.refresh_retry_countdowns();
        self.engine.retain_routes(&ids);
        Ok(())
    }
    /// Apply only a peer's own inventory and routes. Never accept third-party claims.
    pub fn merge_peer(&mut self, peer_id: &str, incoming: &State) -> ControlResult<()> {
        validate_peer(incoming, peer_id)?;
        if !self
            .state
            .machines
            .iter()
            .any(|m| m.id == peer_id && m.connected && m.online)
        {
            return Err(ControlError::invalid(
                "This computer is no longer authorised or connected.",
            ));
        }
        if incoming.this_machine_id != peer_id {
            return Err(ControlError::invalid("The peer identity changed."));
        }
        let removed: Vec<_> = self
            .state
            .routes
            .iter()
            .filter(|r| {
                r.source_machine_id == peer_id
                    && r.destination_machine_id == self.state.this_machine_id
                    && !incoming
                        .routes
                        .iter()
                        .any(|next| next.id == r.id && next.source_machine_id == peer_id)
            })
            .cloned()
            .collect();
        for route in &removed {
            self.stop_home(route);
        }
        if let Some(peer) = self.state.machines.iter_mut().find(|m| m.id == peer_id) {
            peer.enabled = incoming.settings.enabled;
            let advertised = incoming.machines.iter().find(|m| m.id == peer_id);
            peer.network = advertised.and_then(|m| m.network.clone());
            peer.media_available = advertised.and_then(|m| m.media_available);
            peer.console_locked = advertised.is_some_and(|m| m.console_locked);
        }
        self.state.apps.retain(|a| a.machine_id != peer_id);
        self.state.input_receivers.remove(peer_id);
        if incoming.input_receivers.contains(peer_id) {
            self.state.input_receivers.insert(peer_id.to_owned());
        }
        self.state.inputs.retain(|i| i.machine_id != peer_id);
        self.state
            .input_feeds
            .retain(|f| f.output.machine_id != peer_id);
        self.state.input_feeds.extend(
            incoming
                .input_feeds
                .iter()
                .filter(|f| {
                    f.output.machine_id == peer_id
                        && f.source_machine_id == self.state.this_machine_id
                        && is_input_feed(&f.output.id)
                })
                .cloned(),
        );
        self.state
            .input_feeds
            .sort_by(|a, b| a.output.machine_id.cmp(&b.output.machine_id));
        self.state.inputs.extend(
            incoming
                .inputs
                .iter()
                .filter(|i| {
                    i.machine_id == peer_id
                        && is_input(&i.id)
                        && incoming.routes.iter().any(|r| {
                            r.source_machine_id == peer_id
                                && r.app_id == i.id
                                && r.state == "active"
                                && r.destination_machine_id == self.state.this_machine_id
                        })
                })
                .cloned(),
        );
        self.state.sort_inputs();
        self.state.apps.extend(
            incoming
                .apps
                .iter()
                .filter(|a| a.machine_id == peer_id && !is_input(&a.id))
                .cloned(),
        );
        self.state.outputs.retain(|o| o.machine_id != peer_id);
        self.state.outputs.extend(
            incoming
                .outputs
                .iter()
                .filter(|o| o.machine_id == peer_id && !is_input_feed(&o.id))
                .cloned(),
        );
        for route in self
            .state
            .routes
            .iter()
            .filter(|r| r.source_machine_id == peer_id)
        {
            self.state.peer_retries.remove(&route.id);
        }
        let now = std::time::Instant::now();
        for route in incoming
            .routes
            .iter()
            .filter(|r| r.source_machine_id == peer_id)
        {
            if let Some(ms) = route.retry_after_ms.filter(|ms| *ms > 0) {
                // Only a relative duration crosses machines; never compare their clocks.
                self.state.peer_retries.insert(
                    route.id.clone(),
                    now + std::time::Duration::from_millis(ms.min(60_000)),
                );
            }
        }
        self.state.routes.retain(|r| r.source_machine_id != peer_id);
        self.state.routes.extend(
            incoming
                .routes
                .iter()
                .filter(|r| {
                    r.source_machine_id == peer_id
                        && (!is_input_feed(&r.output_id) || is_input(&r.app_id))
                        && (!is_input(&r.app_id)
                            || r.destination_machine_id == self.state.this_machine_id)
                })
                .cloned(),
        );
        self.state
            .apps
            .sort_by(|a, b| (&a.machine_id, &a.id).cmp(&(&b.machine_id, &b.id)));
        self.state
            .outputs
            .sort_by(|a, b| (&a.machine_id, &a.id).cmp(&(&b.machine_id, &b.id)));
        self.state.routes.sort_by(|a, b| a.id.cmp(&b.id));
        self.state.sanitize();
        self.reconcile()
    }
}
fn patch(target: &mut Value, update: &Value) -> ControlResult<()> {
    let object = update
        .as_object()
        .ok_or_else(|| ControlError::invalid("Send a JSON object."))?;
    for (key, value) in object {
        if target.get(key).is_none() || !value.is_boolean() {
            return Err(ControlError::invalid(format!(
                "Unknown switch or invalid value: {key}."
            )));
        }
        target[key] = value.clone();
    }
    Ok(())
}
pub fn stats_problems(route: &Route) -> Vec<Problem> {
    let mut result = vec![];
    let stats = &route.stats;
    let mut add = |code: &str, message: String| {
        result.push(Problem::new(
            code,
            message,
            Some(route.id.clone()),
            Some(route.destination_machine_id.clone()),
        ))
    };
    let ceiling_measurement = if route.profile == Profile::Listen {
        stats.required_ms.or(stats.delay_ms)
    } else {
        stats.delay_ms
    };
    if let Some(delay) = ceiling_measurement
        .filter(|d| route.profile != Profile::Live && *d > route.profile.ceiling_ms())
    {
        add(
            "delay_ceiling",
            if route.profile == Profile::Listen && stats.required_ms.is_some() {
                format!("The network needs {:.0} ms of safety buffer; the delay choice is {:.0} ms ({:.0} ms held).",delay,route.profile.ceiling_ms(),stats.buffer_ms.unwrap_or(0.))
            } else {
                format!(
                    "The network or output is busy; sound needs {:.0} ms right now (the delay choice is {:.0} ms).",
                    delay, route.profile.ceiling_ms()
                )
            },
        );
    }
    // Older receivers have only a cumulative counter. New ones explicitly
    // clear the live warning after sustained recovery, not the history.
    if stats.dropouts.unwrap_or(0) > 0 && stats.engine["gap_recent"].as_bool() != Some(false) {
        add(
            "dropouts",
            "Playback had a gap. If it keeps happening, choose a longer delay.".into(),
        );
    }
    if stats.resampling == Some(true) || stats.not_bit_exact {
        if stats.clipped_samples > 0 {
            add("clipped","The audio reached full scale and was limited. Lower the app volumes for more headroom.".into());
        }
        add(
            "not_bit_exact",
            "Samples have been mixed, scaled, converted or adjusted for timing; playback is not bit-exact.".into(),
        );
    }
    if stats.forced_corrections.unwrap_or(0) > 0 {
        add(
            "forced_correction",
            "The device clocks drifted too far; a timing correction was needed.".into(),
        );
    }
    result
}

pub fn is_own_playback(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id == "audio-routed"
        || id == "audio-routed.exe"
        || id.ends_with("/audio-routed")
        || id.ends_with("/audio-routed.exe")
        || id.ends_with("\\audio-routed.exe")
}
pub fn peak(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., 1.)
    } else {
        0.
    }
}
impl Stats {
    pub fn sanitize(&mut self) {
        // Round-trip through JSON bounds every floating point measurement, including
        // future fields. Optional nonfinite measurements become null.
        fn numbers(value: &mut Value) {
            match value {
                Value::Number(n) if n.is_f64() => {
                    *value = serde_json::json!(n.as_f64().unwrap_or(0.).clamp(-1e9, 1e9));
                }
                Value::Object(o) => {
                    for v in o.values_mut() {
                        numbers(v);
                    }
                }
                Value::Array(a) => {
                    a.truncate(120);
                    for v in a {
                        numbers(v);
                    }
                }
                Value::String(s) => {
                    while s.len() > 512 {
                        s.pop();
                    }
                }
                _ => {}
            }
        }
        if let Ok(mut value) = serde_json::to_value(&*self) {
            numbers(&mut value);
            *self = serde_json::from_value(value).unwrap_or_default();
        }
    }
}
pub const MAX_ITEMS: usize = 128;
pub const MAX_TEXT: usize = 512;
pub fn validate_peer(state: &State, peer: &str) -> ControlResult<()> {
    if state.this_machine_id != peer
        || state.apps.len() > MAX_ITEMS
        || state.inputs.len() > MAX_ITEMS
        || state.input_feeds.len() > 1
        || state.outputs.len() > MAX_ITEMS
        || state.routes.len() > MAX_ITEMS
        || state.machines.len() > MAX_ITEMS
    {
        return Err(ControlError::invalid("The peer sent too much inventory."));
    }
    fn bounded(v: &Value) -> bool {
        match v {
            Value::String(s) => s.len() <= MAX_TEXT,
            Value::Array(a) => a.len() <= MAX_ITEMS && a.iter().all(bounded),
            Value::Object(o) => o.values().all(bounded),
            _ => true,
        }
    }
    if !bounded(
        &serde_json::to_value(state).map_err(|_| {
            ControlError::invalid("The request could not be read. Check its fields.")
        })?,
    ) {
        return Err(ControlError::invalid(
            "The peer sent an oversized inventory field.",
        ));
    }
    Ok(())
}
impl State {
    fn sort_inputs(&mut self) {
        self.inputs.sort_by(|a, b| {
            (&a.machine_id, !a.is_default, &a.name, &a.id).cmp(&(
                &b.machine_id,
                !b.is_default,
                &b.name,
                &b.id,
            ))
        });
    }
    pub fn sanitize(&mut self) {
        for machine in &mut self.machines {
            if let Some(network) = &mut machine.network {
                if !matches!(network.kind.as_str(), "ethernet" | "wifi" | "other") {
                    network.kind = "other".into();
                }
                if !matches!(network.band_ghz, Some(2.4) | Some(5.) | Some(6.)) {
                    network.band_ghz = None;
                }
            }
        }
        for app in &mut self.apps {
            if app
                .icon_id
                .as_deref()
                .is_some_and(|id| !crate::icons::valid_id(id))
            {
                app.icon_id = None;
            }
            app.volume = peak(app.volume);
            app.level_left = peak(app.level_left);
            app.level_right = peak(app.level_right);
            app.temporary = app.id.starts_with("pid:");
        }
        for output in &mut self.outputs {
            output.level_left = peak(output.level_left);
            output.level_right = peak(output.level_right);
            output.sample_rate = output.sample_rate.clamp(8000, 384000);
        }
        for route in &mut self.routes {
            route.stats.sanitize();
        }
    }
    /// An input's name and session only belong on its chosen receiver.
    pub(crate) fn for_receiver(&self, peer: &str) -> Self {
        let mut state = self.for_peer();
        state.input_feeds.retain(|f| f.source_machine_id == peer);
        state
            .routes
            .retain(|r| !is_input(&r.app_id) || r.destination_machine_id == peer);
        state
            .inputs
            .retain(|i| state.routes.iter().any(|r| r.app_id == i.id));
        state
    }
    /// Never amplify/rebroadcast another daemon's claims.
    pub fn for_peer(&self) -> Self {
        let mut state = self.clone();
        state.nearby = None;
        state.machines.retain(|m| m.id == self.this_machine_id);
        state.apps.retain(|a| a.machine_id == self.this_machine_id);
        state
            .input_receivers
            .retain(|id| id == &self.this_machine_id);
        state.inputs.retain(|i| {
            i.machine_id == self.this_machine_id
                && state.routes.iter().any(|r| {
                    r.source_machine_id == self.this_machine_id
                        && r.app_id == i.id
                        && r.state == "active"
                })
        });
        state.inputs.truncate(MAX_ITEMS);
        state
            .input_feeds
            .retain(|f| f.output.machine_id == self.this_machine_id);
        state
            .outputs
            .retain(|o| o.machine_id == self.this_machine_id);
        state
            .routes
            .retain(|r| r.source_machine_id == self.this_machine_id);
        state.problems.clear();
        state.notice = None;
        state.apps.truncate(MAX_ITEMS);
        state.outputs.truncate(MAX_ITEMS);
        state.routes.truncate(MAX_ITEMS);
        state.refresh_retry_countdowns();
        state.sanitize();
        state
    }
}

fn has_technical_detail(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "permission missing:",
        "expected value at line",
        " at line ",
        "os error",
        "hresult",
        "0x",
        "access is denied",
        "invalid character",
        "could not parse",
    ]
    .iter()
    .any(|s| lower.contains(s))
}
pub fn plain_error(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("permission") || error.contains("access is denied") {
        "Allow system audio recording in Privacy & Security, then try again."
    } else if error.contains("parse") || error.contains("expected value") || error.contains("json")
    {
        "The sound service could not read a response. Try again."
    } else if error.contains("save") || error.contains("storage") || error.contains("disk") {
        "Your changes could not be saved. Check available disk space and try again."
    } else {
        "Sound could not be shared. Try again or choose another output."
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    #[test]
    fn retry_doubles_to_sixty_seconds_and_resets_only_after_a_healthy_minute() {
        let mut now = std::time::Instant::now();
        let mut retry = Retry {
            attempts: 0,
            next: now,
            healthy_since: None,
            reason: String::new(),
        };
        for seconds in [5, 10, 20, 40, 60, 60] {
            retry.failed(now, "output unavailable".into());
            assert_eq!(retry.next.duration_since(now).as_secs(), seconds);
            let attempts = retry.attempts;
            retry.failed(now, "duplicate poll".into());
            assert_eq!(retry.attempts, attempts);
            now = retry.next;
        }
        retry.healthy(now);
        retry.healthy(now + std::time::Duration::from_secs(59));
        assert!(retry.attempts > 0);
        retry.healthy(now + std::time::Duration::from_secs(60));
        assert_eq!(retry.attempts, 0);
        now += std::time::Duration::from_secs(61);
        retry.failed(now, "failed again".into());
        assert_eq!(retry.next.duration_since(now).as_secs(), 5);
    }
}
