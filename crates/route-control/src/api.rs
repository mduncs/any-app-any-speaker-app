use crate::{storage, ControlError, Controller, Mutation, State as ModelState};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive},
        IntoResponse, Response, Sse,
    },
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
mod input_feed;

pub struct Link {
    pub rank: String,
    pub sender: mpsc::Sender<crate::peer::Frame>,
    pub warmup: Arc<crate::live_start::Window>,
}
struct Persistence {
    durable: Value,
    last_attempt: tokio::time::Instant,
    saved_revision: Option<u64>,
}
type PendingIcons = BTreeMap<(String, String), watch::Sender<Option<Arc<Vec<u8>>>>>;
pub struct Service {
    pub(crate) nearby: std::sync::OnceLock<crate::nearby::Hub>,
    pub controller: Mutex<Controller>,
    pub history: std::sync::Mutex<crate::history::History>,
    pub icon_cache: std::sync::Mutex<crate::icons::Cache>,
    pub icon_pending: Mutex<PendingIcons>,
    pub media: Option<Arc<dyn crate::MediaLink>>,
    pub directory: PathBuf,
    pub token: String,
    pub changes: watch::Sender<ModelState>,
    pub links: Mutex<BTreeMap<String, Link>>,
    pub pending: Mutex<BTreeMap<String, oneshot::Sender<Result<ModelState, ControlError>>>>,
    pub fake: bool,
    pub identity: Result<ed25519_dalek::SigningKey, String>,
    pub discovery_fresh: AtomicBool,
    /// Explicit same-PC tailnet integration instances share one verified node.
    pub instance_node_id: std::sync::OnceLock<String>,
    pub test_instrument: std::sync::OnceLock<Value>,
    shutting_down: AtomicBool,
    shutdown_result: Mutex<Option<Result<(), String>>>,
    shutdown_complete: watch::Sender<bool>,
    permission_request: Mutex<()>,
    persistence: Mutex<Persistence>,
    last_verified: Mutex<tokio::time::Instant>,
    paired: std::sync::Mutex<std::collections::BTreeSet<String>>,
}
impl Service {
    pub fn new(controller: Controller, directory: PathBuf, token: String, fake: bool) -> Arc<Self> {
        let (changes, _) = watch::channel(controller.state.clone());
        let durable = std::fs::read(directory.join("state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(|v| v["version"] == 2)
            .unwrap_or(Value::Null);
        let identity = storage::identity(&directory);
        let pins: BTreeMap<String, Value> = std::fs::read(directory.join("peer-keys.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let discovery_fresh = !controller
            .state
            .problems
            .iter()
            .any(|p| p.code == "tailscale_unavailable");
        let service = Arc::new(Self {
            nearby: Default::default(),
            test_instrument: Default::default(),
            history: std::sync::Mutex::new(crate::history::History::default()),
            icon_cache: Default::default(),
            icon_pending: Default::default(),
            media: controller.engine.media_link(),
            controller: Mutex::new(controller),
            directory,
            token,
            changes,
            links: Mutex::new(BTreeMap::new()),
            pending: Mutex::new(BTreeMap::new()),
            fake,
            identity,
            paired: std::sync::Mutex::new(pins.into_keys().collect()),
            discovery_fresh: AtomicBool::new(discovery_fresh),
            instance_node_id: std::sync::OnceLock::new(),
            shutting_down: AtomicBool::new(false),
            shutdown_result: Mutex::new(None),
            shutdown_complete: watch::channel(false).0,
            permission_request: Mutex::new(()),
            persistence: Mutex::new(Persistence {
                durable,
                last_attempt: tokio::time::Instant::now(),
                saved_revision: None,
            }),
            last_verified: Mutex::new(tokio::time::Instant::now()),
        });
        let weak = Arc::downgrade(&service);
        service
            .controller
            .try_lock()
            .unwrap()
            .engine
            .set_live_start(crate::live_start::Starter(weak.clone()));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let Some(service) = weak.upgrade() else {
                    break;
                };
                service.flush().await;
                service
                    .history
                    .lock()
                    .unwrap()
                    .sample(&service.changes.borrow(), crate::history::now_ms());
                if !service.fake && !service.discovery_fresh.load(Ordering::Acquire) {
                    let age = service.last_verified.lock().await.elapsed();
                    if age >= Duration::from_secs(60) {
                        service.discovery_result(Err("Tailscale has been unavailable for a minute; sharing is paused until it can verify your computers.".into()),age).await;
                    }
                }
            }
        });
        service
    }
    pub fn owned_icon(&self, id: &str) -> Option<Arc<Vec<u8>>> {
        let state = self.changes.borrow();
        let result =
            state
                .local_icons
                .0
                .lock()
                .unwrap()
                .get(id, &state.apps, &state.this_machine_id);
        result
    }
    pub async fn icon(&self, id: &str) -> Option<Arc<Vec<u8>>> {
        if !crate::icons::valid_id(id) {
            return None;
        }
        if let Some(png) = self.owned_icon(id) {
            return Some(png);
        }
        if let Some(png) = self.icon_cache.lock().unwrap().get(id) {
            return Some(png);
        }
        let owner = {
            let state = self.changes.borrow();
            state
                .apps
                .iter()
                .find(|a| a.machine_id != state.this_machine_id && a.icon_id.as_deref() == Some(id))
                .map(|a| a.machine_id.clone())
        }?;
        let sender = self.links.lock().await.get(&owner)?.sender.clone();
        let key = (owner, id.to_string());
        let (mut receiver, first) = {
            let mut pending = self.icon_pending.lock().await;
            if let Some(tx) = pending.get(&key) {
                (tx.subscribe(), false)
            } else {
                let (tx, rx) = watch::channel(None);
                pending.insert(key.clone(), tx);
                (rx, true)
            }
        };
        if first
            && sender
                .try_send(crate::peer::Frame::IconRequest { id: id.into() })
                .is_err()
        {
            self.icon_pending.lock().await.remove(&key);
            return None;
        }
        let result =
            tokio::time::timeout(Duration::from_secs(2), receiver.wait_for(|p| p.is_some()))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|p| p.clone());
        if first {
            self.icon_pending.lock().await.remove(&key);
        }
        result
    }
    pub async fn power(&self, sleeping: bool) {
        let _ = self
            .update(|c| {
                let own = c.state.this_machine_id.clone();
                c.power(&own, sleeping)
            })
            .await;
        // The stop barrier above has restored local sound before any announcement.
        let senders: Vec<_> = self
            .links
            .lock()
            .await
            .values()
            .map(|link| link.sender.clone())
            .collect();
        let mut flushed = vec![];
        for sender in senders {
            let done = Arc::new(tokio::sync::Notify::new());
            if sender
                .try_send(crate::peer::Frame::Power {
                    sleeping,
                    flushed: Some(done.clone()),
                })
                .is_ok()
            {
                flushed.push(done);
            }
        }
        // Bound the entire flush, not each peer, to the OS notification budget.
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            for done in flushed {
                done.notified().await;
            }
        })
        .await;
    }
    pub(crate) fn remember_daemon(&self, id: &str) {
        self.paired.lock().unwrap().insert(id.into());
    }
    pub fn public_state(&self, mut state: ModelState) -> ModelState {
        state.refresh_retry_countdowns();
        if let Some(info) = state.nearby.as_mut() {
            info.tailscale = self.discovery_fresh.load(Ordering::Acquire);
            if !info.tailscale
                && !state.routes.iter().any(|r| {
                    r.destination_machine_id != r.source_machine_id
                        && !crate::nearby::is_peer(&r.destination_machine_id)
                        && !crate::nearby::is_peer(&r.source_machine_id)
                })
                && (info.phase == "connected" || state.this_machine_id == "waiting-for-tailscale")
            {
                // First install with no account: explain the two choices
                // in setup instead of reporting a broken audio destination.
                state.problems.retain(|p| {
                    !matches!(
                        p.code.as_str(),
                        "tailscale_unavailable" | "control_listener" | "media_listener"
                    )
                });
            }
        }
        let paired = self.paired.lock().unwrap();
        state.machines.retain(|m| {
            m.is_self || m.connected || (m.mac_address.is_some() && paired.contains(&m.id))
        });
        state
    }
    pub async fn snapshot(&self) -> ModelState {
        let mut state = self.controller.lock().await.state.clone();
        state.refresh_retry_countdowns();
        state
    }
    /// Runtime truth is committed even if an operation or persistence reports an
    /// error. In particular, peer loss and going home can never be undone.
    pub async fn update<F>(&self, f: F) -> Result<ModelState, ControlError>
    where
        F: FnOnce(&mut Controller) -> Result<(), ControlError>,
    {
        let mut controller = self.controller.lock().await;
        self.apply_update(&mut controller, f)
    }
    /// Marker invalidation and mutation share the persistence/controller lock.
    /// A queued mutation cannot have its invalidation overwritten by a save.
    pub async fn update_durable<F>(&self, f: F) -> Result<ModelState, ControlError>
    where
        F: FnOnce(&mut Controller) -> Result<(), ControlError>,
    {
        let mut controller = self.controller.lock().await;
        storage::begin_save(&self.directory).map_err(ControlError::engine)?;
        self.persistence.lock().await.saved_revision = None;
        self.apply_update(&mut controller, f)
    }
    fn apply_update<F>(&self, controller: &mut Controller, f: F) -> Result<ModelState, ControlError>
    where
        F: FnOnce(&mut Controller) -> Result<(), ControlError>,
    {
        let before = structural(&controller.state);
        let result = f(controller);
        controller.state.sanitize();
        self.history.lock().unwrap().sync(&controller.state);
        if before != structural(&controller.state) {
            controller.state.revision = controller.state.revision.saturating_add(1);
            self.changes.send_replace(controller.state.clone());
        } else {
            // Heartbeats read current telemetry without taking the controller
            // lock. Refresh that cache without notifying structural subscribers.
            self.changes.send_if_modified(|cached| {
                *cached = controller.state.clone();
                false
            });
        }
        result?;
        Ok(controller.state.clone())
    }
    /// Debounced durable writes; no telemetry, connectivity or peer claims reach disk.
    pub async fn flush(&self) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let mut controller = self.controller.lock().await;
        let mut saved = self.persistence.lock().await;
        if saved.saved_revision == Some(controller.state.revision) {
            return;
        }
        let durable = storage::durable(&controller.state);
        if durable == saved.durable && self.directory.join("saved").is_file() {
            saved.saved_revision = Some(controller.state.revision);
            return;
        }
        if saved.last_attempt.elapsed() < Duration::from_millis(300) {
            return;
        }
        saved.last_attempt = tokio::time::Instant::now();
        let before = controller.state.problems.clone();
        controller
            .state
            .problems
            .retain(|p| p.code != "storage_error");
        let saved_ok = match storage::save(&self.directory, &controller.state) {
            Ok(()) => {
                saved.durable = durable;
                true
            }
            Err(error) => {
                saved.saved_revision = None;
                controller.state.problems.push(crate::Problem::new(
                    "storage_error",
                    crate::plain_error(&error),
                    None,
                    None,
                ));
                false
            }
        };
        if before != controller.state.problems {
            controller.state.revision = controller.state.revision.saturating_add(1);
            self.changes.send_replace(controller.state.clone());
        }
        if saved_ok {
            saved.saved_revision = Some(controller.state.revision);
        }
    }
    pub async fn peer_allowed(&self, id: &str) -> bool {
        if self.shutting_down.load(Ordering::Acquire) {
            return false;
        }
        let controller = self.controller.lock().await;
        let state = &controller.state;
        let available = if crate::nearby::is_peer(id) {
            controller.engine.nearby().is_some_and(|p| p.paired(id))
        } else {
            state.machines.iter().any(|m| m.is_self && m.online)
        };
        !state.sleeping.contains(&state.this_machine_id)
            && available
            && state
                .machines
                .iter()
                .any(|m| !m.is_self && m.id == id && m.online)
    }
    pub async fn session_allowed(&self, id: &str, rank: &str) -> bool {
        if self.shutting_down.load(Ordering::Acquire) {
            return false;
        }
        let linked = self
            .links
            .lock()
            .await
            .get(id)
            .is_some_and(|link| link.rank == rank);
        // Only authenticated, currently authorised sessions enter this map.
        // Discovery and shutdown revoke them without waiting for media polling.
        linked
    }
    /// Successful discovery is an authoritative same-user allow list. A failed
    /// pass holds established links for at most 60 seconds, refusing new links.
    pub async fn discovery_result(
        &self,
        result: Result<Vec<crate::Machine>, String>,
        failure_age: Duration,
    ) {
        if result.is_ok() {
            *self.last_verified.lock().await = tokio::time::Instant::now();
        }
        self.discovery_fresh
            .store(result.is_ok(), Ordering::Release);
        let _ = self
            .update(|c| {
                c.state
                    .problems
                    .retain(|p| p.code != "tailscale_unavailable");
                match result {
                    Ok(discovered) => {
                        let local_changed =
                            discovered.iter().find(|m| m.is_self).is_some_and(|m| {
                                c.state
                                    .machines
                                    .iter()
                                    .find(|old| old.is_self)
                                    .is_some_and(|old| {
                                        old.address != m.address || old.online != m.online
                                    })
                            });
                        if let Some(mut own) = discovered.iter().find(|m| m.is_self).cloned() {
                            if let Some(old) = c.state.machines.iter().find(|m| m.is_self) {
                                own.control_port = old.control_port;
                                own.media_port = old.media_port;
                                own.mac_address = old.mac_address.clone();
                                own.network = old.network.clone();
                                own.console_locked = old.console_locked;
                            }
                            own.enabled = c.state.settings.enabled;
                            c.engine.rebind_media(&own);
                            if own.id != c.state.this_machine_id {
                                c.state.adopt_identity(&own.id);
                            }
                            if let Some(old) = c.state.machines.iter_mut().find(|m| m.is_self) {
                                *old = own;
                            } else {
                                c.state.machines.push(own);
                            }
                        }
                        for old in c.state.machines.iter_mut().filter(|m| !m.is_self) {
                            if crate::nearby::is_peer(&old.id) {continue}
                            if !discovered
                                .iter()
                                .any(|m| !m.is_self && m.id == old.id && m.user_id == old.user_id)
                            {
                                old.online = false;
                                old.connected = false;
                            }
                        }
                        for mut machine in discovered.into_iter().filter(|m| !m.is_self) {
                            if crate::nearby::is_peer(&machine.id) {continue}
                            if let Some(old) =
                                c.state.machines.iter_mut().find(|m| m.id == machine.id)
                            {
                                machine.connected = old.connected
                                    && machine.online
                                    && !local_changed
                                    && old.address == machine.address;
                                machine.enabled = old.enabled;
                                machine.mac_address = old.mac_address.clone();
                                machine.network = old.network.clone();
                                machine.media_available = old.media_available;
                                machine.console_locked = old.console_locked;
                                machine.media_port = old.media_port;
                                *old = machine;
                            } else {
                                c.state.machines.push(machine);
                            }
                        }
                    }
                    Err(message) => {
                        c.state.problems.push(crate::Problem::new(
                            "tailscale_unavailable",
                            format!("{message} Saved routes are kept and will reconnect automatically when Tailscale returns."),
                            None,
                            None,
                        ));
                        if failure_age >= Duration::from_secs(60) {
                            for machine in c.state.machines.iter_mut().filter(|m| !m.is_self) {
                                if crate::nearby::is_peer(&machine.id) {continue}
                                machine.online = false;
                                machine.connected = false;
                            }
                        }
                    }
                }
                c.reconcile()
            })
            .await;
        let state = self.snapshot().await;
        let mut links = self.links.lock().await;
        links.retain(|id, link| {
            let allowed = state
                .machines
                .iter()
                .any(|m| m.id == *id && m.online && m.connected);
            if !allowed {
                let _ = link.sender.try_send(crate::peer::Frame::Close);
            }
            allowed
        });
    }
    async fn levels(&self) -> Value {
        let mut c = self.controller.lock().await;
        let own = c.state.this_machine_id.clone();
        for index in 0..c.state.apps.len() {
            if c.state.apps[index].machine_id == own {
                let levels = c.engine.app_levels(&c.state.apps[index].id);
                c.state.apps[index].level_left = crate::peak(levels[0]);
                c.state.apps[index].level_right = crate::peak(levels[1]);
            }
        }
        for index in 0..c.state.outputs.len() {
            if c.state.outputs[index].machine_id == own {
                let levels = c.engine.output_levels(&c.state.outputs[index].id);
                c.state.outputs[index].level_left = crate::peak(levels[0]);
                c.state.outputs[index].level_right = crate::peak(levels[1]);
            }
        }
        for index in 0..c.state.routes.len() {
            if c.state.routes[index].source_machine_id == own
                || c.state.routes[index].destination_machine_id == own
            {
                let mut stats = c.engine.stats(&c.state.routes[index]);
                stats.sanitize();
                stats.media_port = c.state.routes[index].stats.media_port;
                stats.ceiling_ms = c.state.routes[index].profile.ceiling_ms();
                // Keep the visible resampler status established by reconcile.
                if c.state.routes[index].stats.resampling == Some(true) {
                    stats.resampling = Some(true);
                    stats.bit_exact = Some(false);
                }
                c.state.routes[index].stats = stats;
            }
        }
        let state = &c.state;
        let inputs = state.routes.iter().filter(|r| r.source_machine_id == own &&
            crate::is_input(&r.app_id) && r.state == "active").map(|r| {
            let [left, right] = c.engine.app_levels(&r.app_id);
            json!({"machine_id":own, "id":r.app_id, "level_left":crate::peak(left), "level_right":crate::peak(right)})
        }).collect::<Vec<_>>();
        json!({"inputs":inputs, "machines": state.machines.iter().map(|m| json!({"id": m.id, "rtt_ms": self.history.lock().unwrap().rtt.get(&m.id).copied().flatten()})).collect::<Vec<_>>(), "apps":state.apps.iter().map(|a| json!({"machine_id":a.machine_id,"id":a.id,"is_playing":a.is_playing,"level_left":a.level_left,"level_right":a.level_right,"mixer": if a.machine_id==own {c.engine.app_diagnostics(&a.id)} else {Value::Null}})).collect::<Vec<_>>(),
            "outputs":state.outputs.iter().map(|o| json!({"machine_id":o.machine_id,"id":o.id,"level_left":o.level_left,"level_right":o.level_right})).collect::<Vec<_>>(),
            "routes":state.routes.iter().map(|r| json!({"id":r.id,"state":r.state,"retry_after_ms":state.retry_after_ms(r),"stats":r.stats})).collect::<Vec<_>>()})
    }
    pub async fn shutdown(&self) -> Result<(), String> {
        // OS notifications and the API can arrive together. Save the original
        // preferences once, before disabling playback for restoration.
        let mut completed = self.shutdown_result.lock().await;
        if let Some(result) = &*completed {
            return result.clone();
        }
        self.shutting_down.store(true, Ordering::Release);
        let mut controller = self.controller.lock().await;
        let durable = controller.state.clone();
        controller.state.settings.enabled = false;
        let restored = controller.reconcile().map_err(|e| e.message);
        let saved = storage::clean_shutdown(&self.directory, &durable);
        let result = restored.and(saved);
        self.changes.send_replace(controller.state.clone());
        *completed = Some(result.clone());
        self.shutdown_complete.send_replace(true);
        result
    }
    pub async fn wait_for_shutdown(&self) {
        let mut complete = self.shutdown_complete.subscribe();
        let _ = complete.wait_for(|done| *done).await;
    }
    pub async fn request_capture_permission(&self) -> Result<ModelState, ControlError> {
        let _request = self.permission_request.lock().await;
        let backend = self.controller.lock().await.backend.clone();
        // A permission dialog can wait for the user indefinitely. Neither the
        // controller nor the media thread may wait with it.
        let permission = tokio::task::spawn_blocking(move || backend.request_capture_permission())
            .await
            .map_err(|e| ControlError::engine(e.to_string()))?;
        self.update(|c| {
            c.state.problems.retain(|p| p.code != "capture_permission");
            if let audio_types::Permission::Missing(ref message) = permission {
                c.state.problems.push(crate::Problem::new(
                    "capture_permission",
                    message.clone(),
                    None,
                    Some(c.state.this_machine_id.clone()),
                ));
            }
            if !matches!(permission, audio_types::Permission::Missing(_)) {
                c.retry_capture_now()?;
            }
            Ok(())
        })
        .await
    }
    async fn bring_here(&self, body: &Value) -> Result<ModelState, ControlError> {
        let snapshot = self.snapshot().await;
        let target = body["machine_id"]
            .as_str()
            .filter(|id| *id == snapshot.this_machine_id)
            .ok_or_else(|| ControlError::invalid("Choose this computer to play sound on it."))?;
        let mut moved = 0;
        let mut stayed = vec![];
        for app in snapshot
            .apps
            .iter()
            .filter(|a| !crate::is_own_playback(&a.id))
        {
            if app.private && app.machine_id != target {
                stayed.push(format!("{} is private and stayed", app.name));
                continue;
            }
            let unroute = Mutation {
                path: "unroute".into(),
                body: json!({"machine_id":app.machine_id,"app_id":app.id}),
            };
            if self.mutate(unroute).await.is_err() {
                stayed.push(format!("{} could not move", app.name));
                continue;
            }
            if app.machine_id != target {
                let route = Mutation {
                    path: "route".into(),
                    body: json!({"machine_id":app.machine_id,"app_id":app.id,"destination_machine_id":target}),
                };
                if self.mutate(route).await.is_err() {
                    stayed.push(format!("{} stayed on its computer", app.name));
                    continue;
                }
            }
            moved += 1;
        }
        let mut state = self.snapshot().await;
        state.notice = Some(format!(
            "Playing {moved} apps on this computer.{}",
            if stayed.is_empty() {
                String::new()
            } else {
                format!(" {}.", stayed.join(". "))
            }
        ));
        Ok(state)
    }
    pub async fn mutate(&self, mutation: Mutation) -> Result<ModelState, ControlError> {
        if mutation.path == "input" {
            // Sessions are never persisted or forwarded. In particular a Stop
            // must still work if saving unrelated preferences is unavailable.
            return self.update(|c| c.mutate(&mutation)).await;
        }
        if ["permission", "shutdown"].contains(&mutation.path.as_str()) {
            return Err(ControlError::invalid(
                "Use this computer's local API for this action.",
            ));
        }
        if mutation.path == "forget-peer" {
            return Err(ControlError::invalid(
                "Trusted keys can only be reset through the local repair endpoint.",
            ));
        }
        let own = self.controller.lock().await.state.this_machine_id.clone();
        if let Some(owner) = mutation.owner().filter(|id| *id != own) {
            if mutation.path == "app" && mutation.body.get("private").is_some() {
                return Err(ControlError::invalid(
                    "Private can only be changed on the app's own computer.",
                ));
            }
            if !self.peer_allowed(owner).await {
                return Err(ControlError::invalid(
                    "This computer is no longer authorised.",
                ));
            }
            let id = storage::random_hex().map_err(ControlError::engine)?;
            let (tx, rx) = oneshot::channel();
            let sender = self
                .links
                .lock()
                .await
                .get(owner)
                .map(|link| link.sender.clone())
                .ok_or_else(|| ControlError {
                    status: 409,
                    code: "peer_unavailable".into(),
                    message: "This computer is unavailable. Try again when it reconnects.".into(),
                })?;
            self.pending.lock().await.insert(id.clone(), tx);
            if sender
                .try_send(crate::peer::Frame::Request {
                    id: id.clone(),
                    mutation,
                })
                .is_err()
            {
                self.pending.lock().await.remove(&id);
                return Err(ControlError {
                    status: 409,
                    code: "peer_unavailable".into(),
                    message: "The connection is busy or unavailable. Try again.".into(),
                });
            }
            let response = tokio::time::timeout(Duration::from_secs(5), rx).await;
            self.pending.lock().await.remove(&id);
            match response {
                Ok(Ok(result)) => { result?; Ok(self.snapshot().await) },
                _ => Err(ControlError { status: 409, code: "peer_timeout".into(), message: "The other computer did not confirm the change. Check its state before trying again.".into() }),
            }
        } else {
            self.update_durable(|c| c.mutate(&mutation)).await
        }
    }
}
fn structural(state: &ModelState) -> Value {
    let mut value = serde_json::to_value(state).unwrap_or(Value::Null);
    value["revision"] = 0.into();
    for field in ["apps", "outputs"] {
        if let Some(items) = value[field].as_array_mut() {
            for item in items {
                if let Some(object) = item.as_object_mut() {
                    object.remove("level_left");
                    object.remove("level_right");
                    object.remove("is_playing");
                }
            }
        }
    }
    if let Some(routes) = value["routes"].as_array_mut() {
        for route in routes {
            route.as_object_mut().unwrap().remove("stats");
            route.as_object_mut().unwrap().remove("retry_after_ms");
        }
    }
    value
}
impl IntoResponse for ControlError {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"error":{"code":self.code,"message":self.message}})),
        )
            .into_response()
    }
}
async fn auth(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if !headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .is_some_and(valid_host)
    {
        return ControlError {
            status: 403,
            code: "invalid_host".into(),
            message: "Use the local loopback API address.".into(),
        }
        .into_response();
    }
    if service.shutting_down.load(Ordering::Acquire) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let valid = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .is_some_and(|token| constant_time_eq(token.as_bytes(), service.token.as_bytes()));
    if !valid {
        return ControlError {
            status: 401,
            code: "unauthorized".into(),
            message: "Read the local API token file and send it as a Bearer token.".into(),
        }
        .into_response();
    }
    next.run(request).await
}
fn valid_host(host: &str) -> bool {
    let (name, port) = host
        .split_once(':')
        .map(|(h, p)| (h, Some(p)))
        .unwrap_or((host, None));
    (name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost"))
        && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0))
}
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0, |diff, (l, r)| diff | (l ^ r))
        == 0
}
#[derive(serde::Deserialize)]
struct HistoryQuery {
    route_id: Option<String>,
    machine_id: Option<String>,
    since_t_ms: Option<u64>,
}
async fn icon(
    State(service): State<Arc<Service>>,
    Path(id): Path<String>,
) -> Result<Response, ControlError> {
    let png = service
        .icon(&id)
        .await
        .ok_or_else(|| ControlError::missing("This app icon is not available."))?;
    Ok((
        [
            ("Content-Type", "image/png"),
            ("Cache-Control", "max-age=31536000, immutable"),
        ],
        png.as_ref().clone(),
    )
        .into_response())
}
async fn history(
    State(service): State<Arc<Service>>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<crate::history::HistoryReply>, ControlError> {
    Ok(Json(service.history.lock().unwrap().get(
        query.route_id.as_deref(),
        query.machine_id.as_deref(),
        query.since_t_ms,
    )?))
}
async fn read(
    State(service): State<Arc<Service>>,
    Path(action): Path<String>,
) -> Result<Json<Value>, ControlError> {
    if action == "levels" {
        return Ok(Json(service.levels().await));
    }
    let state = service.public_state(service.snapshot().await);
    let value = match action.as_str() {
        "state" | "status" => serde_json::to_value(state),
        "apps" => serde_json::to_value(state.apps),
        "inputs" => serde_json::to_value(
            state
                .inputs
                .iter()
                .filter(|i| i.machine_id == state.this_machine_id)
                .collect::<Vec<_>>(),
        ),
        "outputs" => serde_json::to_value(state.outputs),
        "input-feeds" => serde_json::to_value(state.input_feeds),
        "routes" => serde_json::to_value(state.routes),
        "rules" => serde_json::to_value(state.rules),
        "settings" => serde_json::to_value(state.settings),
        "doctor" => serde_json::to_value(state.problems),
        "instrument" => Ok(service
            .test_instrument
            .get()
            .cloned()
            .unwrap_or(Value::Null)),
        _ => return Err(ControlError::missing("This API endpoint is not available.")),
    }
    .map_err(|e| ControlError::engine(e.to_string()))?;
    Ok(Json(value))
}
async fn write(
    State(service): State<Arc<Service>>,
    Path(action): Path<String>,
    payload: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<ModelState>, ControlError> {
    if ![
        "input",
        "route",
        "places",
        "unroute",
        "app",
        "rules",
        "settings",
        "bring-here",
        "forget-peer",
    ]
    .contains(&action.as_str())
    {
        return Err(ControlError::missing("This API endpoint is not available."));
    }
    let Json(body) = payload.map_err(|_| {
        ControlError::invalid("Send a valid JSON request with the required fields.")
    })?;
    if action == "forget-peer" {
        let id = body["machine_id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= crate::MAX_TEXT)
            .ok_or_else(|| ControlError::invalid("Choose one peer to forget."))?;
        let state = service.snapshot().await;
        if !state.machines.iter().any(|m| m.id == id && !m.is_self) {
            return Err(ControlError::missing(
                "Choose a known peer, rather than this computer.",
            ));
        }
        // Close media before removing the pin. The next authenticated handshake
        // must prove possession of its key again.
        if let Some(link) = service.links.lock().await.remove(id) {
            let _ = link.sender.try_send(crate::peer::Frame::Close);
        }
        service
            .update(|c| {
                if let Some(peer) = c.state.machines.iter_mut().find(|m| m.id == id) {
                    peer.connected = false;
                }
                c.state
                    .problems
                    .retain(|p| p.machine_id.as_deref() != Some(id));
                c.reconcile()
            })
            .await?;
        storage::forget_peer(&service.directory, id).map_err(ControlError::engine)?;
        service.paired.lock().unwrap().remove(id);
        return Ok(Json(service.public_state(service.snapshot().await)));
    }
    if action == "bring-here" {
        return Ok(Json(service.public_state(service.bring_here(&body).await?)));
    }
    Ok(Json(service.public_state(
        service.mutate(Mutation { path: action, body }).await?,
    )))
}
async fn events(State(service): State<Arc<Service>>) -> impl IntoResponse {
    let receiver = service.changes.subscribe();
    let stream = futures_util::stream::unfold(
        (receiver, true, service),
        |(mut rx, initial, service)| async move {
            if !initial {
                tokio::select! {
                    result = rx.changed() => { if result.is_err() { return None; } }
                    _ = service.wait_for_shutdown() => return None,
                }
            }
            if service.shutting_down.load(Ordering::Acquire) {
                return None;
            }
            let state = service.public_state(rx.borrow_and_update().clone());
            let event = Event::default()
                .event("state")
                .id(state.revision.to_string())
                .json_data(state)
                .unwrap();
            Some((Ok::<_, Infallible>(event), (rx, false, service)))
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
async fn permission(State(service): State<Arc<Service>>) -> Result<Json<ModelState>, ControlError> {
    Ok(Json(
        service.public_state(service.request_capture_permission().await?),
    ))
}
async fn shutdown(State(service): State<Arc<Service>>) -> Result<Json<ModelState>, ControlError> {
    service.shutdown().await.map_err(ControlError::engine)?;
    Ok(Json(service.public_state(service.snapshot().await)))
}
async fn nearby_action(
    State(service): State<Arc<Service>>,
    Json(action): Json<crate::nearby::Action>,
) -> Result<Json<ModelState>, ControlError> {
    service
        .nearby
        .get()
        .ok_or_else(|| ControlError::invalid("Nearby isn't available in this app."))?
        .action(action)
        .await?;
    Ok(Json(service.public_state(service.snapshot().await)))
}
pub fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/v1/nearby", axum::routing::post(nearby_action))
        .route("/v1/permission", axum::routing::post(permission))
        .route("/v1/input-feed", axum::routing::post(input_feed::open))
        .route("/v1/shutdown", axum::routing::post(shutdown))
        .route("/v1/events", get(events))
        .route("/v1/history", get(history))
        .route("/v1/icons/{id}", get(icon))
        .route("/v1/{action}", get(read).post(write))
        .fallback(|| async { ControlError::missing("This API endpoint is not available.") })
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(service.clone(), auth))
        .with_state(service)
}
pub async fn bind(port: u16) -> Result<tokio::net::TcpListener, String> {
    tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| if e.kind() == std::io::ErrorKind::AddrInUse {
            format!("The sound service could not start because port {port} is already in use. Stop the other sound service or proof daemon, then press Start again.")
        } else { format!("Could not open the local API: {e}") })
}
pub async fn serve_listener(
    service: Arc<Service>,
    listener: tokio::net::TcpListener,
) -> Result<(), String> {
    axum::serve(listener, router(service.clone()))
        .with_graceful_shutdown(async move { service.wait_for_shutdown().await })
        .await
        .map_err(|e| e.to_string())
}
pub async fn serve(service: Arc<Service>, port: u16) -> Result<(), String> {
    serve_listener(service, bind(port).await?).await
}
