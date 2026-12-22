//! The real audio adapter. One worker owns captures, UDP and output mixers;
//! device callbacks only copy into a preallocated lock-free verification ring.
#[cfg(test)]
use crate::backend::TEST_APP;
use crate::backend::{is_test_app, Shared};
use audio_engine::{
    ring::{audio_ring, RingConsumer},
    Config, Engine as Playout, RenderBlock,
};
use audio_harness::{Signal, Verifier};
use audio_transport::{
    decode, frames_per_packet, ClockEstimate, Control, Datagram, Packet, ResendCache, MAX_DATAGRAM,
};
use audio_types::*;
use route_control::{is_input, App, Engine, Machine, MediaReport, Output, Profile, Route, Stats};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{SocketAddr, UdpSocket},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

// stderr can be a slow disk or a pipe owned by the launcher. In particular,
// synchronously logging the first stream on Windows stalled the device clock
// by ~640 ms. Only non-real-time setup may start this writer. A full queue
// drops diagnostics, never audio, and shutdown never joins a stuck writer.
static LOG: std::sync::OnceLock<mpsc::SyncSender<String>> = std::sync::OnceLock::new();

fn start_log() {
    LOG.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(24);
        let _ = thread::Builder::new()
            .name("audio-diagnostics".into())
            .spawn(move || {
                use std::io::Write;
                for message in rx {
                    let _ = writeln!(std::io::stderr(), "{message}");
                }
            });
        tx
    });
}
macro_rules! media_log {
    ($($arg:tt)*) => {
        if let Some(log) = LOG.get() {
            let _ = log.try_send(format!($($arg)*));
        }
    };
}

// Every packet, engine call, resend deadline and clock exchange uses this
// process's monotonic timebase. Offset exchange handles different epochs.
pub(crate) fn mono_ns() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .min((u64::MAX - 1_000_000_000) as u128) as u64
        + 1_000_000_000
}

fn profile(p: Profile) -> audio_engine::Profile {
    match p {
        Profile::Listen => audio_engine::Profile::Listen,
        Profile::Watch => audio_engine::Profile::Watch,
        Profile::Live => audio_engine::Profile::Live,
    }
}
#[derive(Default)]
struct Snapshot {
    warming: bool,
    capture_owners: BTreeMap<String, bool>,
    capture_fast: BTreeMap<String, bool>,
    stats: BTreeMap<String, Stats>,
    failed_until: BTreeMap<String, Instant>,
    reports: Vec<MediaReport>,
    report_peers: BTreeMap<String, String>,
    udp_peers: BTreeMap<String, Instant>,
    apps: BTreeMap<String, [f32; 2]>,
    outputs: BTreeMap<String, [f32; 2]>,
    output_formats: BTreeMap<String, Format>,
    output_fast: BTreeMap<String, bool>,
    problem: Option<String>,
    published: Option<Instant>,
}
type PreparedCapture = (Box<dyn CaptureStream>, Option<f64>);
enum Job {
    #[cfg(test)]
    FreezeOutput(String),
    #[cfg(test)]
    Crash,
    SendStall(Instant),
    Fault,
    Rebind(SocketAddr),
    Privacy(mpsc::SyncSender<Result<(), String>>),
    Retain(Vec<String>),
    WarmOutput(String, Box<Sink>, mpsc::SyncSender<Result<(), String>>),
    DestinationFailed(Box<Route>, String),
    Plan(
        App,
        Vec<(Route, Machine)>,
        Option<PreparedCapture>,
        BTreeMap<String, Sink>,
        mpsc::SyncSender<Result<(), String>>,
    ),
    Receive(
        Box<Route>,
        Machine,
        Option<Box<Sink>>,
        mpsc::SyncSender<Result<(), String>>,
    ),
    Stop(Box<Route>, mpsc::SyncSender<Result<(), String>>),
    Reports(String, Vec<MediaReport>),
    Quit,
}
pub struct RealEngine {
    live_start: Option<route_control::live_start::Starter>,
    nearby: route_control::nearby::Media,
    backend: Arc<Shared>,
    tx: mpsc::Sender<Job>,
    snapshot: Arc<Mutex<Snapshot>>,
    worker: Option<thread::JoinHandle<()>>,
    reaper: Option<thread::JoinHandle<()>>,
    dispose: Option<mpsc::Sender<Retired>>,
    verify: bool,
}
impl RealEngine {
    #[cfg(test)]
    pub fn new(
        backend: Arc<Shared>,
        bind: SocketAddr,
        verify: bool,
        low_frames: u64,
        allow_loopback: bool,
    ) -> Result<Self, String> {
        Self::with_cable(backend, bind, verify, low_frames, allow_loopback, None)
    }
    pub fn with_cable(
        backend: Arc<Shared>,
        bind: SocketAddr,
        verify: bool,
        low_frames: u64,
        allow_loopback: bool,
        cable_peer: Option<SocketAddr>,
    ) -> Result<Self, String> {
        if !(audio_transport::is_tailnet(bind.ip()) || allow_loopback && bind.ip().is_loopback()) {
            return Err("Media must bind to a tailnet address.".into());
        }
        start_log();
        // Discovery parks at an unassigned tailnet network address before
        // sign-in. Leave the OS network alone until a verified address arrives.
        let (socket, bind_problem) = if parked(bind) {
            (None, None)
        } else {
            match open_media(bind) {
                Ok(socket) => (Some(socket), None),
                Err(error) => {
                    media_log!(
                        "audio-routed: media bind_failed os_error={}",
                        error.raw_os_error().unwrap_or_default()
                    );
                    (
                        None,
                        Some(format!(
                            "Could not open audio connection at {bind}; retrying: {error}"
                        )),
                    )
                }
            }
        };
        // Initialize the indexed music bed before any device clock starts.
        if backend.test_source || low_frames > 0 {
            let _ = Signal::default().sample(0, 0);
        }
        let (dispose, retired) = mpsc::channel();
        let reaper = thread::Builder::new()
            .name("audio-device-release".into())
            .spawn(move || {
                while let Ok(value) = retired.recv() {
                    match value {
                        Retired::Value(value) => drop(value),
                        Retired::Barrier(reply) => {
                            let _ = reply.send(());
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot {
            problem: bind_problem.clone(),
            published: Some(Instant::now()),
            ..Snapshot::default()
        }));
        let view = snapshot.clone();
        let shared_backend = backend.clone();
        let nearby = route_control::nearby::Media::default();
        let direct = nearby.clone();
        let worker = thread::Builder::new()
            .name("audio-route-media".into())
            .spawn(move || {
                let mut initial = (socket, bind_problem);
                let mut bind = bind;
                loop {
                    let (socket, bind_problem) = initial;
                    let mut worker = Worker {
                        cable: crate::cable::Cable::new(bind, cable_peer)
                            .with_nearby(direct.clone()),
                        realtime: audio_harness::priority::Priority::enter(),
                        backend: backend.clone(),
                        socket,
                        bind,
                        bind_problem,
                        verify,
                        low_frames,
                        allow_loopback,
                        sources: BTreeMap::new(),
                        receivers: BTreeMap::new(),
                        outputs: BTreeMap::new(),
                        clocks: BTreeMap::new(),
                        snapshot: view.clone(),
                        last_clock: Instant::now() - Duration::from_secs(1),
                        last_publish: Instant::now(),
                        tokens: 0.,
                        token_time: Instant::now(),
                        oversized: 0,
                        send_errors: 0,
                        net: NetCounters::default(),
                        last_udp: BTreeMap::new(),
                        socket_health: SocketHealth::new(),
                        send_stall: None,
                        resends: VecDeque::new(),
                        history: BTreeMap::new(),
                        events: BTreeMap::new(),
                        failures: BTreeMap::new(),
                        failed_until: BTreeMap::new(),
                        stopped: BTreeMap::new(),
                        app_peaks: BTreeMap::new(),
                        capture_scratch: vec![0.; 8192],
                    };
                    // If device or media code unwinds, dropping the worker releases
                    // its captures and port. Keep the channels held by established
                    // control sessions and rebuild from the next reconciliation.
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        Worker::run(&mut worker, &rx)
                    }))
                    .is_ok()
                    {
                        return;
                    }
                    bind = worker.bind;
                    drop(worker);
                    let problem = "The audio worker stopped. Restarting automatically.".to_owned();
                    media_log!("audio-routed: media worker_restarting");
                    {
                        let mut state = view.lock().unwrap_or_else(|e| e.into_inner());
                        *state = Snapshot {
                            problem: Some(problem.clone()),
                            ..Snapshot::default()
                        };
                        view.clear_poison();
                    }
                    thread::sleep(Duration::from_secs(1));
                    initial = (None, Some(problem));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            backend: shared_backend,
            live_start: None,
            nearby,
            tx,
            snapshot,
            worker: Some(worker),
            reaper: Some(reaper),
            dispose: Some(dispose),
            verify,
        })
    }
    fn prepare_sink(&self, route: &Route) -> Result<Option<Sink>, String> {
        let remote = route.source_machine_id != route.destination_machine_id;
        self.open_sink(
            &route.output_id,
            route.profile != Profile::Listen || !remote,
            remote,
        )
    }
    fn open_sink(&self, id: &str, low_latency: bool, remote: bool) -> Result<Option<Sink>, String> {
        let output = self
            .backend
            .outputs()?
            .into_iter()
            .find(|o| o.id.0 == id)
            .ok_or("The chosen output disappeared.")?;
        if output.channels == 0 || output.channels > 32 || output.sample_rate == 0 {
            return Err("The output reported an unsupported native format.".into());
        }
        let output_format = Format {
            sample_rate: output.sample_rate,
            channels: output.channels,
        };
        {
            let snapshot = self.snapshot.lock().unwrap();
            if snapshot.output_formats.get(id) == Some(&output_format)
                && (!low_latency || snapshot.output_fast.get(id) == Some(&true))
            {
                return Ok(None);
            }
        }
        // Allocate test instrumentation before the device clock starts.
        let proof_ring = self.verify.then(|| {
            audio_ring(
                output_format.sample_rate as usize * 2,
                output_format.channels as usize,
            )
        });
        let (stream, period) = self
            .backend
            .open_output(&output.id, output_format, low_latency)?;
        let mut render: Box<dyn RenderStream> = Box::new(DeferredRender {
            inner: Some(stream),
            dispose: self.dispose.as_ref().unwrap().clone(),
        });
        let capacity = render.writable();
        // On a fresh remote sink, opening the stream and handing it to the
        // media worker can outlast a single device period. This silent reserve
        // runs down during initial network priming; render() keeps its short
        // steady-state queue. Do not increase latency on local output moves.
        let handoff = if remote {
            (output_format.sample_rate * 12 / 1000) as usize
        } else {
            0
        };
        let prefill = (playout_frames(output_format.sample_rate, period, !low_latency)
            .max(handoff)
            * output_format.channels as usize)
            .min(capacity);
        if render.write(&vec![0.; prefill]) != prefill {
            return Err("The output could not accept its silent startup buffer.".into());
        }
        let mut tap = None;
        if let Some((mut producer, consumer)) = proof_ring {
            if !render.set_device_tap(Box::new(move |samples| {
                producer.write(samples);
            })) {
                return Err("This backend cannot verify its last step before the device yet. Run without --verify only for an explicitly unverified check.".into());
            }
            tap = Some(consumer);
        }
        let underruns_at_open = render.underruns();
        Ok(Some(Sink {
            warm_until: None,
            prepared_live: false,
            stream: render,
            period,
            low_latency,
            capacity,
            format: output_format,
            tap,
            expected: VecDeque::new(),
            synchronized: false,
            tap_frames: 0,
            tap_errors: 0,
            underruns_at_open,
            peak: [0.; 2],
            limited: 0,
            converters: BTreeMap::new(),
            last_clock: 0,
            clock_changed: Instant::now(),
            write_blocked_since: None,
            opened: Instant::now(),
        }))
    }
    fn call(
        &self,
        make: impl FnOnce(mpsc::SyncSender<Result<(), String>>) -> Job,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .send(make(tx))
            .map_err(|_| "The audio worker stopped.".to_string())?;
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "The audio worker did not respond.".to_string())?;
        // Teardown restores local policy before the API returns, while another
        // route's playout keeps running on the media worker.
        let (done, wait) = mpsc::sync_channel(1);
        if let Some(dispose) = &self.dispose {
            let _ = dispose.send(Retired::Barrier(done));
            wait.recv_timeout(Duration::from_secs(5))
                .map_err(|_| "Audio device cleanup is still pending.".to_string())?;
        }
        result
    }
}
impl Drop for RealEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(Job::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.dispose.take();
        if let Some(reaper) = self.reaper.take() {
            let _ = reaper.join();
        }
    }
}
struct MediaHandle {
    tx: mpsc::Sender<Job>,
    snapshot: Arc<Mutex<Snapshot>>,
}
impl route_control::MediaLink for MediaHandle {
    fn peer_alive(&self, peer: &str) -> bool {
        self.snapshot
            .lock()
            .unwrap()
            .udp_peers
            .get(peer)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
    }
    fn reports(&self, peer: &str) -> Vec<MediaReport> {
        let view = self.snapshot.lock().unwrap();
        view.reports
            .iter()
            .filter(|r| {
                view.report_peers
                    .get(&r.route_id)
                    .is_some_and(|p| p == peer)
            })
            .cloned()
            .collect()
    }
    fn accept(&self, peer: &str, reports: Vec<MediaReport>) {
        let _ = self.tx.send(Job::Reports(peer.into(), reports));
    }
}
impl Engine for RealEngine {
    fn set_live_start(&mut self, start: route_control::live_start::Starter) {
        self.live_start = Some(start);
    }
    fn warm_live_output(&mut self, output: &str) {
        // Never replace an active mixer or change its format for a hint.
        {
            let view = self.snapshot.lock().unwrap();
            if view.output_formats.contains_key(output) || view.warming {
                return;
            }
        }
        if let Ok(Some(sink)) = self.open_sink(output, true, true) {
            let _ = self.call(|reply| Job::WarmOutput(output.to_owned(), Box::new(sink), reply));
        }
    }
    fn nearby(&self) -> Option<route_control::nearby::Media> {
        Some(self.nearby.clone())
    }
    fn app_icon(&self, app: &audio_types::AppInfo) -> Option<Vec<u8>> {
        self.backend.app_icon(app)
    }
    fn network(&self) -> Option<route_control::Network> {
        self.backend.network()
    }

    fn inject_send_stall(&mut self, duration: Duration) {
        let _ = self.tx.send(Job::SendStall(Instant::now() + duration));
    }
    fn media_link(&self) -> Option<Arc<dyn route_control::MediaLink>> {
        Some(Arc::new(MediaHandle {
            tx: self.tx.clone(),
            snapshot: self.snapshot.clone(),
        }))
    }

    fn runtime_problem(&self) -> Option<String> {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            return Some("The audio worker stopped. Restart the sound service.".into());
        }
        let view = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if view
            .published
            .is_some_and(|time| time.elapsed() > Duration::from_secs(5))
        {
            return Some("The audio worker is not responding.".into());
        }
        view.problem.clone()
    }
    fn rebind_media(&mut self, machine: &Machine) {
        if let Ok(ip) = machine.address.parse() {
            let _ = self
                .tx
                .send(Job::Rebind(SocketAddr::new(ip, machine.media_port)));
        }
    }
    fn private_apps(&mut self, apps: &[AppId]) {
        if self.backend.set_exclusions(apps) {
            let _ = self.call(Job::Privacy);
        }
    }
    fn retain_routes(&mut self, ids: &[String]) {
        let _ = self.tx.send(Job::Retain(ids.to_vec()));
    }
    fn destination_failed(&mut self, route: &Route, message: &str) {
        let _ = self.tx.send(Job::DestinationFailed(
            Box::new(route.clone()),
            message.into(),
        ));
    }
    fn app_diagnostics(&self, app_id: &str) -> serde_json::Value {
        self.backend.mixer_runtime(&AppId(app_id.into()))
    }
    fn backend_failed(&mut self) {
        let _ = self.tx.send(Job::Fault);
    }
    fn start(&mut self, _: &Route, _: &Machine) -> Result<(), String> {
        Err("Audio starts through the app's shared capture plan.".into())
    }
    fn sync_app(
        &mut self,
        app: &App,
        destinations: &[(Route, Machine)],
    ) -> Vec<(String, Result<(), String>)> {
        if is_input(&app.id)
            && (app.category != "input"
                || app.plays_home
                || destinations.len() != 1
                || destinations.iter().any(|(r, _)| {
                    r.destination_machine_id == r.source_machine_id
                        || r.output_id.is_empty()
                        || r.follow_default_output
                }))
        {
            return destinations
                .iter()
                .map(|(r, _)| {
                    (
                        r.id.clone(),
                        Err("Choose one explicit remote output for this input.".into()),
                    )
                })
                .collect();
        }
        // A missing socket cannot carry a remote route. Do not mute capture or
        // create streams which will only fail health checks and churn outputs.
        let nearby = self.nearby.clone();
        let requires_socket = |(r, _): &(Route, Machine)| {
            r.source_machine_id != r.destination_machine_id
                && !nearby.paired(&r.destination_machine_id)
        };
        if destinations.iter().any(&requires_socket) {
            if let Some(problem) = self.runtime_problem() {
                let local: Vec<_> = destinations
                    .iter()
                    .filter(|pair| !requires_socket(pair))
                    .cloned()
                    .collect();
                let mut results = if local.is_empty() {
                    vec![]
                } else {
                    self.sync_app(app, &local)
                };
                results.extend(
                    destinations
                        .iter()
                        .filter(|pair| requires_socket(pair))
                        .map(|(r, _)| (r.id.clone(), Err(problem.clone()))),
                );
                return results;
            }
        }
        // Any route means the app is away from home (H1 lets go of home), so a
        // local replayer (iQualize) matters for a move between outputs too.
        if !is_input(&app.id) {
            self.backend
                .replay
                .remote(&AppId(app.id.clone()), !destinations.is_empty());
        }
        // OS capture activation can take hundreds of milliseconds. Prepare it
        // off the playout worker so another app's output keeps being supplied.
        let low_latency = destinations.iter().any(|(r, _)| {
            r.profile != Profile::Listen || r.source_machine_id == r.destination_machine_id
        });
        let mode_changed = {
            let snapshot = self.snapshot.lock().unwrap();
            snapshot
                .capture_owners
                .get(&app.id)
                .is_some_and(|home| *home != app.plays_home)
                || snapshot
                    .capture_fast
                    .get(&app.id)
                    .is_some_and(|fast| *fast != low_latency)
        };
        if mode_changed {
            for (route, _) in destinations {
                let _ = self.stop(route);
            }
        }
        // A cold remote mixer can be much slower than the entire Live
        // playout budget. Give one approved output a head start before
        // opening a local mixer, the final PID check or any capture.
        if let Some(starter) = &self.live_start {
            if let Some((route, _)) = destinations.iter().find(|(r, _)| {
                r.profile == Profile::Live
                    && r.source_machine_id != r.destination_machine_id
                    && !route_control::is_input_feed(&r.output_id)
            }) {
                let new_source = !self
                    .snapshot
                    .lock()
                    .unwrap()
                    .capture_owners
                    .contains_key(&app.id);
                if new_source {
                    starter.prepare(&route.destination_machine_id, &route.output_id);
                }
            }
        }
        // Prepare local outputs before starting capture. Otherwise a slow
        // endpoint open turns into a permanent startup capture backlog.
        let prepared_sinks = (|| -> Result<BTreeMap<String, Sink>, String> {
            let mut sinks = BTreeMap::new();
            for (route, _) in destinations
                .iter()
                .filter(|(r, _)| r.source_machine_id == r.destination_machine_id)
            {
                if !sinks.contains_key(&route.output_id) {
                    if let Some(sink) = self.prepare_sink(route)? {
                        sinks.insert(route.output_id.clone(), sink);
                    }
                }
            }
            Ok(sinks)
        })();
        let sinks = match prepared_sinks {
            Ok(sinks) => sinks,
            Err(error) => {
                return destinations
                    .iter()
                    .map(|(r, _)| (r.id.clone(), Err(error.clone())))
                    .collect()
            }
        };
        let prepare = (|| {
            if self
                .snapshot
                .lock()
                .unwrap()
                .capture_owners
                .contains_key(&app.id)
            {
                return Ok(None);
            }
            let generation = route_control::process::generation(&app.id);
            if app.temporary
                && destinations.iter().any(|(r, _)| {
                    r.process_generation.is_none() || r.process_generation != generation
                })
            {
                return Err("This temporary process ended. Choose it again.".into());
            }
            let low_latency = destinations.iter().any(|(r, _)| {
                r.profile != Profile::Listen || r.source_machine_id == r.destination_machine_id
            });
            let (capture, latency) =
                self.backend
                    .capture(&AppId(app.id.clone()), !app.plays_home, low_latency)?;
            let capture = Box::new(DeferredCapture {
                inner: Some(capture),
                dispose: self.dispose.as_ref().unwrap().clone(),
            }) as Box<dyn CaptureStream>;
            if app.temporary && route_control::process::generation(&app.id) != generation {
                drop(capture);
                return Err("This process changed while capture was opening.".into());
            }
            Ok(Some((capture, latency)))
        })();
        let result = prepare.and_then(|capture| {
            self.call(|reply| Job::Plan(app.clone(), destinations.to_vec(), capture, sinks, reply))
        });
        destinations
            .iter()
            .map(|(r, _)| (r.id.clone(), result.clone()))
            .collect()
    }
    fn receive(&mut self, route: &Route, source: &Machine) -> Result<(), String> {
        if route.source_machine_id != route.destination_machine_id
            && !self.nearby.paired(&source.id)
        {
            if let Some(problem) = self.runtime_problem() {
                return Err(problem);
            }
        }
        let sink = if route.stats.stream_id.is_some() {
            self.prepare_sink(route)?
        } else {
            None
        };
        self.call(|reply| {
            Job::Receive(
                Box::new(route.clone()),
                source.clone(),
                sink.map(Box::new),
                reply,
            )
        })
    }
    fn stop(&mut self, route: &Route) -> Result<(), String> {
        self.call(|reply| Job::Stop(Box::new(route.clone()), reply))
    }
    fn fallback(&mut self, route: &Route) -> Result<(), String> {
        self.stop(route)
    }
    fn mix(&mut self, _: &App) -> Result<(), String> {
        Ok(())
    }
    fn stats(&self, route: &Route) -> Stats {
        let mut stats = self
            .snapshot
            .lock()
            .unwrap()
            .stats
            .get(&route.id)
            .cloned()
            .unwrap_or_default();
        if route.state == "active" && !is_input(&route.app_id) {
            stats.backend["replayed_here"] =
                serde_json::json!(self.backend.replay.warnings(&AppId(route.app_id.clone())));
        }
        stats
    }
    fn media_healthy(&self, route: &Route) -> bool {
        let snapshot = self.snapshot.lock().unwrap();
        if is_input(&route.app_id)
            && route.stats.stream_id.is_some()
            && !snapshot.capture_owners.contains_key(&route.app_id)
        {
            return false;
        }
        snapshot
            .failed_until
            .get(&route.id)
            .is_none_or(|t| Instant::now() >= *t)
    }
    fn media_reports(&self) -> Vec<MediaReport> {
        self.snapshot.lock().unwrap().reports.clone()
    }
    fn accept_media_reports(&mut self, peer: &str, reports: &[MediaReport]) {
        let _ = self.tx.send(Job::Reports(peer.into(), reports.to_vec()));
    }
    fn app_levels(&self, app: &str) -> [f32; 2] {
        self.snapshot
            .lock()
            .unwrap()
            .apps
            .get(app)
            .copied()
            .unwrap_or_else(|| self.backend.app_levels(app))
    }
    fn output_levels(&self, output: &str) -> [f32; 2] {
        self.snapshot
            .lock()
            .unwrap()
            .outputs
            .get(output)
            .copied()
            .unwrap_or_else(|| self.backend.output_levels(output))
    }
    fn would_feedback(&self, app: &App, _: &Output) -> bool {
        route_control::is_own_playback(&app.id)
    }
}
enum Retired {
    Value(Box<dyn Send>),
    Barrier(mpsc::SyncSender<()>),
}
struct DeferredCapture {
    inner: Option<Box<dyn CaptureStream>>,
    dispose: mpsc::Sender<Retired>,
}
impl CaptureStream for DeferredCapture {
    fn format(&self) -> Format {
        self.inner.as_ref().unwrap().format()
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        self.inner.as_mut().unwrap().read(out)
    }
    fn stats(&self) -> CaptureStats {
        self.inner.as_ref().unwrap().stats()
    }
}
impl Drop for DeferredCapture {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            let _ = self.dispose.send(Retired::Value(Box::new(inner)));
        }
    }
}
struct DeferredRender {
    inner: Option<Box<dyn RenderStream>>,
    dispose: mpsc::Sender<Retired>,
}
impl RenderStream for DeferredRender {
    fn format(&self) -> Format {
        self.inner.as_ref().unwrap().format()
    }
    fn writable(&self) -> usize {
        self.inner.as_ref().unwrap().writable()
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        self.inner.as_mut().unwrap().write(samples)
    }
    fn frames_played(&self) -> u64 {
        self.inner.as_ref().unwrap().frames_played()
    }
    fn underruns(&self) -> u64 {
        self.inner.as_ref().unwrap().underruns()
    }
    fn latency_frames(&self) -> u32 {
        self.inner.as_ref().unwrap().latency_frames()
    }
    fn set_device_tap(&mut self, tap: DeviceTap) -> bool {
        self.inner.as_mut().unwrap().set_device_tap(tap)
    }
}
impl Drop for DeferredRender {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            let _ = self.dispose.send(Retired::Value(Box::new(inner)));
        }
    }
}
struct Source {
    app: App,
    capture: Box<dyn CaptureStream>,
    capture_ms: Option<f64>,
    low_latency: bool,
    last_input: Option<Instant>,
    destinations: BTreeMap<String, Sender>,
}
struct Sender {
    receiver_unhealthy: bool,
    route: Route,
    address: SocketAddr,
    stream: u64,
    format: Format,
    created: Instant,
    acknowledgement: Option<Instant>,
    stats: Stats,
    receiver: Stats,
    sequence: u64,
    position: u64,
    pending: VecDeque<f32>,
    cache: ResendCache,
}
impl Sender {
    fn report(&mut self, peer: &str, report: &MediaReport) {
        if self.route.destination_machine_id != peer || self.stream != report.stream_id {
            return;
        }
        if !report.healthy && !self.receiver_unhealthy {
            media_log!(
                "audio-routed: route={} stream={} receiver unhealthy",
                report.route_id,
                report.stream_id
            );
        }
        self.acknowledgement = Some(Instant::now());
        self.receiver_unhealthy |= !report.healthy;
        self.receiver = report.stats.clone();
    }
}
struct Receiver {
    local: bool,
    delay: crate::delay::Explanation,
    capture_offset: Option<u64>,
    capture_frames: u64,
    route: Route,
    address: SocketAddr,
    engine: Playout,
    last_packet: Option<Instant>,
    opened: Instant,
    verifier: Option<Verifier>,
    verification_interrupted: bool,
    stats: Stats,
    highest_end: u64,
}
struct VerificationPart {
    route: String,
    stream: u64,
    target_ms: f64,
    source_end: u64,
    block: RenderBlock,
}
struct Expected {
    samples: Vec<f32>,
    offset: usize,
    actual: Vec<f32>,
    parts: Vec<VerificationPart>,
}
struct Sink {
    warm_until: Option<Instant>,
    prepared_live: bool,
    stream: Box<dyn RenderStream>,
    period: u32,
    low_latency: bool,
    capacity: usize,
    format: Format,
    tap: Option<RingConsumer>,
    expected: VecDeque<Expected>,
    synchronized: bool,
    tap_frames: u64,
    tap_errors: u64,
    underruns_at_open: u64,
    peak: [f32; 2],
    limited: u64,
    converters: BTreeMap<String, crate::rate::Converter>,
    last_clock: u64,
    clock_changed: Instant,
    write_blocked_since: Option<Instant>,
    opened: Instant,
}
struct Worker {
    cable: crate::cable::Cable,
    realtime: audio_harness::priority::Priority,
    backend: Arc<Shared>,
    socket: Option<UdpSocket>,
    bind: SocketAddr,
    bind_problem: Option<String>,
    verify: bool,
    low_frames: u64,
    allow_loopback: bool,
    sources: BTreeMap<String, Source>,
    receivers: BTreeMap<String, Receiver>,
    outputs: BTreeMap<String, Sink>,
    clocks: BTreeMap<SocketAddr, ClockEstimate>,
    snapshot: Arc<Mutex<Snapshot>>,
    last_clock: Instant,
    last_publish: Instant,
    tokens: f64,
    token_time: Instant,
    oversized: u64,
    send_errors: u64,
    net: NetCounters,
    last_udp: BTreeMap<SocketAddr, Instant>,
    socket_health: SocketHealth,
    send_stall: Option<Instant>,
    resends: VecDeque<(SocketAddr, Packet, u64)>,
    history: BTreeMap<String, Stats>,
    events: BTreeMap<String, Vec<route_control::Event>>,
    failures: BTreeMap<String, (String, MediaReport)>,
    failed_until: BTreeMap<String, Instant>,
    stopped: BTreeMap<String, Stats>,
    app_peaks: BTreeMap<String, [f32; 2]>,
    capture_scratch: Vec<f32>,
}
/// What the media socket actually saw, so a run can say which way a failure went.
#[derive(Default)]
struct NetCounters {
    proof_timing: [u64; 7],
    datagrams_in: u64,
    unknown_source: u64,
    recv_errors: u64,
    token_drops: u64,
    last_error: Option<String>,
    send_would_block: u64,
    socket_reopens: u64,
    socket_reopen_errors: u64,
    recv_connection_resets: u64,
}
fn parked(address: SocketAddr) -> bool {
    address.ip() == std::net::Ipv4Addr::new(100, 64, 0, 0)
}
fn open_media(address: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind(address)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DatagramPath {
    Nearby,
    Socket,
    Cable,
}

impl DatagramPath {
    fn direct(address: SocketAddr) -> Self {
        if address == route_control::nearby::endpoint() {
            Self::Nearby
        } else {
            Self::Cable
        }
    }
    // Report the last original audio datagram, not a heartbeat. A healthy
    // paired tunnel can still spill a packet to the tailnet under pressure.
    fn record(self, stats: &mut Stats) {
        let path = match self {
            Self::Socket => "tailnet",
            Self::Cable => "wireguard-cable",
            Self::Nearby => "wireguard-nearby",
        };
        if stats.path != path {
            path.clone_into(&mut stats.path);
            stats.direct = (self != Self::Socket).then_some(true);
        }
    }
}

fn send_datagram(
    cable: &mut crate::cable::Cable,
    socket: Option<&UdpSocket>,
    blocked: Option<Instant>,
    bytes: &[u8],
    address: SocketAddr,
) -> std::io::Result<DatagramPath> {
    if blocked.is_some_and(|until| Instant::now() < until) {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    if cable.send(address, bytes) {
        return Ok(DatagramPath::direct(address));
    }
    if address == route_control::nearby::endpoint() {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    socket
        .ok_or(std::io::ErrorKind::NotConnected)?
        .send_to(bytes, address)
        .map(|_| DatagramPath::Socket)
}
struct SocketHealth {
    first_send: Option<Instant>,
    completed_send: bool,
    blocked_since: Option<Instant>,
    receive_failed_since: Option<Instant>,
    checked: Instant,
    received: Instant,
    reopened: Option<Instant>,
}
impl SocketHealth {
    fn new() -> Self {
        Self {
            first_send: None,
            completed_send: false,
            blocked_since: None,
            receive_failed_since: None,
            checked: Instant::now(),
            received: Instant::now(),
            reopened: None,
        }
    }
    fn sent(&mut self, result: &std::io::Result<DatagramPath>, counters: &mut NetCounters) {
        // A healthy sidecar says nothing about the system socket used by
        // other peers (and by this one if the cable disconnects).
        if matches!(result, Ok(DatagramPath::Cable | DatagramPath::Nearby)) {
            return;
        }
        self.first_send.get_or_insert_with(Instant::now);
        if let Err(e) = result {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                counters.send_would_block += 1;
            }
            self.blocked_since.get_or_insert_with(Instant::now);
        } else {
            self.completed_send = true;
            self.blocked_since = None;
        }
    }
    fn needs_reopen(&self, active: bool, now: Instant) -> bool {
        active
            && self
                .reopened
                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(10))
            && ((!self.completed_send
                && self
                    .first_send
                    .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(2)))
                || (self
                    .blocked_since
                    .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(10))
                    && now.duration_since(self.received) >= Duration::from_secs(10)))
    }
}
impl Worker {
    fn run(worker: &mut Self, rx: &mpsc::Receiver<Job>) {
        let mut pending = None;
        let mut last = None;
        loop {
            let wake = worker.verify.then(Instant::now);
            if let (Some(start), Some(end)) = (last, wake) {
                worker.proof_interval(0, start, end);
            }
            while let Some(job) = pending.take().or_else(|| rx.try_recv().ok()) {
                match job {
                    #[cfg(test)]
                    Job::Crash => panic!("injected media worker failure"),
                    #[cfg(test)]
                    Job::FreezeOutput(id) => {
                        let sink = worker.outputs.get_mut(&id).unwrap();
                        sink.stream = Box::new(tests::FrozenRender(Instant::now()));
                        sink.write_blocked_since = Some(Instant::now() - Duration::from_secs(2));
                    }
                    Job::SendStall(until) => worker.send_stall = Some(until),
                    Job::Rebind(bind) => {
                        if worker.bind != bind {
                            worker.bind = bind;
                            worker.cable.rebind(bind);
                            worker.socket = None;
                            worker.socket_health.reopened = None;
                        }
                    }
                    Job::Privacy(reply) => {
                        let ids: Vec<_> = worker
                            .sources
                            .values()
                            .filter(|s| !is_input(&s.app.id))
                            .flat_map(|s| s.destinations.keys().cloned())
                            .collect();
                        for id in ids {
                            worker.stop(&id, false);
                        }
                        worker.publish();
                        let _ = reply.send(Ok(()));
                    }
                    Job::Retain(ids) => worker.retain_routes(&ids),
                    Job::WarmOutput(id, mut sink, reply) => {
                        if !worker.outputs.contains_key(&id)
                            && !worker.outputs.values().any(|s| s.warm_until.is_some())
                        {
                            sink.warm_until = Some(Instant::now() + Duration::from_secs(1));
                            worker.outputs.insert(id, *sink);
                            worker.publish();
                        }
                        let _ = reply.send(Ok(()));
                    }
                    Job::DestinationFailed(route, message) => {
                        if let Some(stream_id) = route.stats.stream_id {
                            let mut stats = route.stats.clone();
                            stats.backend = json!({"problem": message});
                            worker.failures.insert(
                                route.id.clone(),
                                (
                                    route.source_machine_id.clone(),
                                    MediaReport {
                                        route_id: route.id,
                                        stream_id,
                                        healthy: false,
                                        stats,
                                    },
                                ),
                            );
                        }
                    }
                    Job::Fault => {
                        let ids: Vec<_> = worker
                            .sources
                            .values()
                            .flat_map(|s| s.destinations.keys().cloned())
                            .chain(worker.receivers.keys().cloned())
                            .collect();
                        for id in ids {
                            worker.stop(&id, true);
                        }
                    }
                    Job::Quit => return,
                    Job::Plan(app, destinations, capture, sinks, reply) => {
                        let _ = reply.send(worker.plan(app, destinations, capture, sinks));
                    }
                    Job::Receive(route, source, sink, reply) => {
                        let _ = reply.send(worker.receive(*route, source, sink.map(|sink| *sink)));
                    }
                    Job::Stop(route, reply) => {
                        worker.stop(&route.id, false);
                        let _ = reply.send(Ok(()));
                    }
                    Job::Reports(peer, reports) => worker.reports(&peer, reports),
                }
            }
            if let Some(t) = wake {
                worker.proof_interval(1, t, Instant::now());
            }
            worker.tick();
            let idle = worker.sources.is_empty()
                && worker.receivers.is_empty()
                && worker.outputs.is_empty();
            last = (worker.verify && !idle).then(Instant::now);
            if idle {
                pending = rx.recv_timeout(Duration::from_millis(50)).ok();
            } else if worker.cable.active() {
                // Incoming frames wake the Mac immediately. Keep a periodic
                // tick even during a gap; Windows park_timeout may round up to
                // an entire scheduler tick, so use its high-resolution sleep.
                #[cfg(windows)]
                thread::sleep(Duration::from_micros(600));
                #[cfg(not(windows))]
                thread::park_timeout(Duration::from_micros(850));
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
    // Peak time per boundary, in microseconds. Only the silent verifier
    // clocks these spans. Don't add logging or file I/O on the audio thread.
    fn proof_interval(&mut self, i: usize, begin: Instant, end: Instant) {
        self.net.proof_timing[i] =
            self.net.proof_timing[i].max(end.saturating_duration_since(begin).as_micros() as u64);
    }
    fn retain_routes(&mut self, ids: &[String]) {
        // Losing our machine identity clears the model in one operation. A
        // forgotten input must also release its OS capture, not just its UI.
        let retired: Vec<_> = self
            .sources
            .values()
            .filter(|s| is_input(&s.app.id))
            .flat_map(|s| s.destinations.keys())
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect();
        for id in retired {
            self.stop(&id, false);
        }
        self.history.retain(|id, _| ids.contains(id));
        self.failed_until.retain(|id, _| ids.contains(id));
        self.stopped.retain(|id, _| ids.contains(id));
        self.events.retain(|id, _| ids.contains(id));
        self.failures.retain(|id, _| ids.contains(id));
        for sink in self.outputs.values_mut() {
            sink.converters.retain(|id, _| ids.contains(id));
        }
        self.last_udp
            .retain(|address, _| self.clocks.contains_key(address));
        if let Ok(mut snapshot) = self.snapshot.try_lock() {
            snapshot.stats.retain(|id, _| ids.contains(id));
            snapshot.failed_until.retain(|id, _| ids.contains(id));
        }
    }
    fn address(&self, machine: &Machine) -> Result<SocketAddr, String> {
        if route_control::nearby::is_peer(&machine.id) {
            return self
                .cable
                .nearby
                .paired(&machine.id)
                .then(route_control::nearby::endpoint)
                .ok_or_else(|| "The nearby computer disconnected.".into());
        }
        let address: SocketAddr = format!("{}:{}", machine.address, machine.media_port)
            .parse()
            .or_else(|_| format!("[{}]:{}", machine.address, machine.media_port).parse())
            .map_err(|_| "The peer's media address is invalid.")?;
        if !(audio_transport::is_tailnet(address.ip())
            || self.allow_loopback && address.ip().is_loopback())
        {
            return Err("Media peers must use tailnet addresses.".into());
        }
        Ok(address)
    }
    fn plan(
        &mut self,
        app: App,
        destinations: Vec<(Route, Machine)>,
        capture: Option<PreparedCapture>,
        mut sinks: BTreeMap<String, Sink>,
    ) -> Result<(), String> {
        let mut local = vec![];
        if app.private
            && destinations
                .iter()
                .any(|(r, _)| r.source_machine_id != r.destination_machine_id)
        {
            return Err("This app is private and stays on its original output.".into());
        }
        if let Some(source) = self.sources.get_mut(&app.id) {
            source.app = app.clone();
        } else {
            let generation = route_control::process::generation(&app.id);
            if app.temporary
                && destinations.iter().any(|(r, _)| {
                    r.process_generation.is_none() || r.process_generation != generation
                })
            {
                return Err("This temporary process ended. Choose it again.".into());
            }
            let (capture, capture_ms) =
                capture.ok_or("This app's capture changed while routing. Try again.")?;
            if app.temporary && route_control::process::generation(&app.id) != generation {
                drop(capture);
                return Err("This process changed while capture was opening.".into());
            }
            self.sources.insert(
                app.id.clone(),
                Source {
                    app: app.clone(),
                    last_input: is_input(&app.id).then(Instant::now),
                    capture,
                    capture_ms,
                    low_latency: destinations.iter().any(|(r, _)| {
                        r.profile != Profile::Listen
                            || r.source_machine_id == r.destination_machine_id
                    }),
                    destinations: BTreeMap::new(),
                },
            );
        }
        for (route, machine) in destinations {
            let address = if route.source_machine_id == route.destination_machine_id {
                SocketAddr::from(([127, 0, 0, 1], 0))
            } else {
                self.address(&machine)?
            };
            let source = self.sources.get_mut(&app.id).unwrap();
            let unchanged = source
                .destinations
                .get(&route.id)
                .is_some_and(|s| s.route.profile == route.profile && s.address == address);
            if unchanged {
                let sender = source.destinations.get_mut(&route.id).unwrap();
                sender.route = route.clone();
                if route.source_machine_id == route.destination_machine_id {
                    let mut offered = route.clone();
                    offered.stats = sender.stats.clone();
                    local.push((offered, machine.clone()));
                }
                continue;
            }
            let stream = u64::from_str_radix(&route_control::storage::random_hex()?[..16], 16)
                .map_err(|e| e.to_string())?;
            let format = source.capture.format();
            frames_per_packet(format)?;
            let stats = Stats {
                stream_id: Some(stream),
                test_signal: is_test_app(&app.id),
                codec: "L24".into(),
                sample_rate: format.sample_rate,
                channels: format.channels,
                path: if route.source_machine_id == route.destination_machine_id {
                    "local"
                } else {
                    ""
                }
                .into(),
                ceiling_ms: route.profile.ceiling_ms(),
                capture_ms: source.capture_ms,
                packetization_ms: Some(
                    if route.source_machine_id == route.destination_machine_id {
                        0.
                    } else {
                        frames_per_packet(format)? as f64 * 1000. / format.sample_rate as f64
                    },
                ),
                ..Stats::default()
            };
            if route.source_machine_id == route.destination_machine_id {
                let mut offered = route.clone();
                offered.stats = stats.clone();
                local.push((offered, machine.clone()));
            }
            source.destinations.insert(
                route.id.clone(),
                Sender {
                    receiver_unhealthy: false,
                    route,
                    address,
                    stream,
                    format,
                    created: Instant::now(),
                    acknowledgement: None,
                    stats,
                    receiver: Stats::default(),
                    sequence: 0,
                    position: 0,
                    pending: VecDeque::new(),
                    cache: ResendCache::new(512),
                },
            );
            if machine.id != app.machine_id {
                self.clocks.entry(address).or_default();
            }
        }
        for (route, machine) in local {
            let sink = sinks.remove(&route.output_id);
            self.receive(route, machine, sink)?;
        }
        self.publish();
        Ok(())
    }
    fn receive(
        &mut self,
        route: Route,
        source: Machine,
        prepared: Option<Sink>,
    ) -> Result<(), String> {
        let Some(stream) = route.stats.stream_id else {
            return Ok(());
        }; // Await authenticated format/stream offer.
        let format = Format {
            sample_rate: route.stats.sample_rate,
            channels: route.stats.channels,
        };
        if !(8000..=192000).contains(&format.sample_rate) || !(1..=8).contains(&format.channels) {
            return Err("The peer proposed an unsupported audio format.".into());
        }
        let address = if route.source_machine_id == route.destination_machine_id {
            SocketAddr::from(([127, 0, 0, 1], 0))
        } else {
            self.address(&source)?
        };
        if self.receivers.get(&route.id).is_some_and(|r| {
            r.engine.config().stream_id == stream
                && r.route.profile == route.profile
                && r.engine.config().format == format
        }) {
            let old_output = self.receivers[&route.id].route.output_id.clone();
            if prepared.is_none() {
                let Some(sink) = self.outputs.get_mut(&route.output_id) else {
                    return Err("The output changed while opening; retrying.".into());
                };
                if sink.warm_until.take().is_some() {
                    sink.prepared_live = true;
                }
            }
            let changed = prepared.is_some() || old_output != route.output_id;
            if changed {
                if let Some(sink) = self.outputs.get_mut(&old_output) {
                    Self::drain_tap(sink, &mut self.receivers);
                }
            }
            let receiver = self.receivers.get_mut(&route.id).unwrap();
            if changed && self.verify {
                // Old device-queued frames can be abandoned by an unplug. Do
                // not invent verification across that unobserved boundary.
                if let Some(verifier) = receiver.verifier.take() {
                    receiver.stats.verifier_checked_frames = verifier.result.checked_frames;
                    receiver.stats.verifier_errors = verifier.result.errors;
                    receiver.stats.backend["verifier_examples"] =
                        serde_json::to_value(verifier.result.examples).unwrap_or_default();
                }
                receiver.verification_interrupted = true;
            }
            receiver.route = route;
            receiver.address = address;
            if let Some(sink) = prepared {
                self.outputs.insert(receiver.route.output_id.clone(), sink);
            }
            let used: BTreeSet<_> = self
                .receivers
                .values()
                .map(|r| r.route.output_id.clone())
                .collect();
            self.outputs.retain(|id, _| used.contains(id));
            self.publish();
            return Ok(());
        }
        // Preserve the shared output across stream renegotiation. Existing
        // expected callback blocks carry their stream generation below.
        let retained = if prepared.is_none() {
            self.outputs.remove(&route.output_id)
        } else {
            None
        };
        self.stop_receiver(&route.id);
        if let Some(sink) = retained {
            self.outputs.insert(route.output_id.clone(), sink);
        }
        if let Some(sink) = prepared {
            self.outputs.insert(route.output_id.clone(), sink);
        }
        let Some(sink) = self.outputs.get_mut(&route.output_id) else {
            return Err("The output changed while opening; retrying.".into());
        };
        if sink.warm_until.take().is_some() {
            sink.prepared_live = true;
        }
        let is_local = route.source_machine_id == route.destination_machine_id;
        let local = is_local;
        let mut engine = Playout::new(if is_local {
            let sink = &self.outputs[&route.output_id];
            let mut config = Config::local(profile(route.profile), stream, format);
            config.initial_target_ms =
                Some((sink.period as f64 * 1000. / sink.format.sample_rate as f64 + 2.).max(4.));
            config
        } else {
            let mut config = Config::new(profile(route.profile), stream, format);
            config.live_join = route.profile == Profile::Live;
            config.live_protection = route.profile == Profile::Live;
            config.live_catchup = route.profile == Profile::Live;
            if self.cable.ready(address) && route.profile == Profile::Live {
                // Paired 4 ms traces: the two receivers have different wake
                // jitter. Budget for a late burst before the first percentile
                // window exists. Reclaim surplus in quiet gaps.
                config.initial_target_ms = Some(if cfg!(windows) { 14. } else { 12. });
                // The isolated null-device pair can sweep starting depths.
                // An installed daemon never takes a tuning value from here.
                if self.verify && matches!(self.bind.port(), 58611 | 58711) {
                    if let Ok(ms @ 8..=48) = std::env::var("AAAS_QA_TARGET_MS")
                        .unwrap_or_default()
                        .parse::<u8>()
                    {
                        config.initial_target_ms = Some(f64::from(ms));
                    }
                }
                config.stable_seconds = 5.;
                config.shrink_step_ms = 2.;
            }
            config
        })?;
        let capture_frames = if route.stats.test_signal {
            0
        } else {
            self.low_frames
        };
        let mut verifier =
            (self.verify && (route.stats.test_signal || capture_frames > 0)).then(|| {
                Verifier::new(
                    Signal {
                        format,
                        mode: if capture_frames > 0 {
                            audio_harness::SignalMode::LowMusic
                        } else {
                            audio_harness::SignalMode::Music
                        },
                        ..Signal::default()
                    },
                    profile(route.profile),
                )
            });
        let mut stats = Stats {
            stream_id: Some(stream),
            sample_rate: format.sample_rate,
            channels: format.channels,
            test_signal: route.stats.test_signal,
            codec: "L24".into(),
            ..Stats::default()
        };
        media_log!(
            "audio-routed: route={} receiving stream={} profile={:?}",
            route.id,
            stream,
            route.profile
        );
        self.failures.remove(&route.id);
        let mut highest_end = 0;
        if is_local {
            stats.path = "local".into();
        } else {
            self.cable.prime(address, stream, format, |at, packet| {
                DatagramPath::direct(address).record(&mut stats);
                if let Some(v) = &mut verifier {
                    v.observe_live_opening(packet.sample_position);
                }
                highest_end = highest_end.max(packet.sample_position + packet.frames() as u64);
                engine.receive(packet, at, 0.);
            });
        }
        self.receivers.insert(
            route.id.clone(),
            Receiver {
                local,
                delay: crate::delay::Explanation::default(),
                capture_offset: None,
                capture_frames,
                route,
                address,
                engine,
                last_packet: (highest_end > 0).then(Instant::now),
                opened: Instant::now(),
                verifier,
                verification_interrupted: false,
                stats,
                highest_end,
            },
        );
        if !is_local {
            self.clocks.entry(address).or_default();
            self.send_control(address, &Control::Hello);
        }
        self.publish();
        Ok(())
    }
    fn stop(&mut self, id: &str, failed: bool) {
        let now = Instant::now();
        let mut stopped = None;
        for source in self.sources.values_mut() {
            if let Some(sender) = source.destinations.remove(id) {
                stopped = Some(sender);
            }
        }
        // Dropping the last capture releases local suppression before publishing fallback.
        self.sources
            .retain(|_, source| !source.destinations.is_empty());
        if let Some(sender) = stopped {
            let mut stats = sender.receiver.clone();
            stats.capture_frames = sender.stats.capture_frames;
            stats.capture_overruns = sender.stats.capture_overruns;
            stats.capture_glitches = sender.stats.capture_glitches;
            let detection = sender.acknowledgement.unwrap_or(sender.created);
            let message = if sender.receiver_unhealthy {
                format!("The receiver reported a media problem; capture was released. Receiver facts: {}",sender.receiver.backend)
            } else if failed {
                format!("Receiver confirmation stopped for {:.0} ms; capture was released. Last receiver: {}",detection.elapsed().as_secs_f64()*1000.,sender.receiver.backend)
            } else if is_input(&sender.route.app_id) {
                "Input sharing stopped; the capture device was released.".into()
            } else {
                "Route stopped; capture was released and the local playback preference restored."
                    .into()
            };
            if failed {
                media_log!("audio-routed: route={id} stream={} peer={} last_udp_ms={:?} socket_ready={} reason={message}", sender.stream, sender.address, self.last_udp.get(&sender.address).map(|t| t.elapsed().as_secs_f64() * 1000.), self.socket.is_some());
            }
            let events = self.events.entry(id.into()).or_default();
            events.push(route_control::Event {
                time_ms: mono_ns() / 1_000_000,
                message,
            });
            if events.len() > 32 {
                events.remove(0);
            }
            // A heartbeat age is a detection interval, not an audible gap.
            // Windows cannot force an already-open stream to move back home.
            stats.fallback_gap_ms = None;
            stats.backend["failure_detection_ms"] =
                (detection.elapsed().as_secs_f64() * 1000.).into();
            if !is_input(&sender.route.app_id) {
                stats.events.push(route_control::Event {time_ms:mono_ns()/1_000_000,message:"Capture stopped and the local playback preference was restored. Windows streams may need to reopen to follow it.".into()});
            }
            self.stopped.insert(id.into(), stats);
        }
        if failed {
            self.failed_until
                .insert(id.into(), now + Duration::from_secs(1));
        }
        self.stop_receiver(id);
        self.publish();
    }
    fn stop_receiver(&mut self, id: &str) {
        for sink in self.outputs.values_mut() {
            sink.converters.remove(id);
        }
        if let Some(receiver) = self.receivers.remove(id) {
            let history = self.history.entry(id.into()).or_default();
            accumulate(history, &receiver.stats);
            history.playout_restarts += 1;
        }
        let active: Vec<_> = self
            .receivers
            .values()
            .map(|r| r.route.output_id.clone())
            .collect();
        self.outputs.retain(|id, _| active.contains(id));
        self.clocks.retain(|address, _| {
            self.receivers.values().any(|r| r.address == *address)
                || self
                    .sources
                    .values()
                    .any(|s| s.destinations.values().any(|d| d.address == *address))
        });
        self.resends
            .retain(|(address, _, _)| self.clocks.contains_key(address));
    }
    fn reports(&mut self, peer: &str, reports: Vec<MediaReport>) {
        for report in reports {
            for source in self.sources.values_mut() {
                if let Some(sender) = source.destinations.get_mut(&report.route_id) {
                    sender.report(peer, &report);
                }
            }
        }
    }
    fn send_control(&mut self, address: SocketAddr, control: &Control) {
        let socket = self.socket.as_ref();
        if let Ok(bytes) = control.encode() {
            let result = send_datagram(&mut self.cable, socket, self.send_stall, &bytes, address);
            if address != route_control::nearby::endpoint() {
                self.socket_health.sent(&result, &mut self.net);
            }
            if let Err(e) = result {
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    self.send_errors += 1;
                }
                self.net.last_error = Some(format!("send control to {address}: {e}"));
            }
        }
    }
    fn heal_socket(&mut self) {
        if parked(self.bind) {
            return;
        }
        let now = Instant::now();
        if let Some(socket) = &self.socket {
            let stale = if self.socket_health.checked.elapsed() >= Duration::from_secs(1) {
                self.socket_health.checked = now;
                socket.local_addr().map_or(true, |bound| {
                    bound.ip() != self.bind.ip()
                        || (self.bind.port() != 0 && bound.port() != self.bind.port())
                })
            } else {
                false
            };
            if !stale
                && !self
                    .socket_health
                    .needs_reopen(!self.clocks.is_empty(), now)
            {
                return;
            }
            let reason = if stale {
                "lost_binding"
            } else {
                "send_stalled"
            };
            media_log!("audio-routed: media {reason}");
            self.socket = None;
        } else if self
            .socket_health
            .reopened
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        // Never bind a placeholder on the missing interface. Loss of a UDP
        // listener must be recoverable even with no routes or send attempts.
        self.socket_health.reopened = Some(now);
        match open_media(self.bind) {
            Ok(socket) => {
                self.socket = Some(socket);
                self.net.socket_reopens += 1;
                media_log!("audio-routed: media reopened");
                self.bind_problem = None;
                self.socket_health = SocketHealth {
                    reopened: Some(now),
                    ..SocketHealth::new()
                };
            }
            Err(e) => {
                self.net.socket_reopen_errors += 1;
                let problem = format!(
                    "Could not open audio connection at {}; retrying: {e}",
                    self.bind
                );
                if self.bind_problem.as_ref() != Some(&problem) {
                    media_log!(
                        "audio-routed: media bind_failed os_error={}",
                        e.raw_os_error().unwrap_or_default()
                    );
                }
                self.bind_problem = Some(problem);
                self.net.last_error = self.bind_problem.clone();
            }
        }
    }
    fn tick(&mut self) {
        let now = Instant::now();
        self.outputs
            .retain(|_, sink| sink.warm_until.is_none_or(|until| until > now));
        let start = self.verify.then(Instant::now);
        self.network();
        let network = self.verify.then(Instant::now);
        self.heal_socket();
        let failed: Vec<_> = self
            .sources
            .values()
            .flat_map(|s| s.destinations.values())
            .filter(|s| {
                s.receiver_unhealthy
                    // Other traffic from the same computer must not keep an
                    // abandoned input open after its own reports disappear.
                    || (is_input(&s.route.app_id)
                        && s.acknowledgement.unwrap_or(s.created).elapsed() > Duration::from_secs(3))
                    || (s.route.source_machine_id != s.route.destination_machine_id
                        && self
                            .last_udp
                            .get(&s.address)
                            .copied()
                            .unwrap_or(s.created)
                            .elapsed()
                            > acknowledgement_grace(&s.receiver).max(Duration::from_secs(3)))
            })
            .map(|s| s.route.id.clone())
            .collect();
        for id in failed {
            media_log!(
                "audio-routed: route={id} stopping after receiver failure or missing peer UDP"
            );
            self.stop(&id, true);
        }
        let health = self.verify.then(Instant::now);
        self.capture();
        let capture = self.verify.then(Instant::now);
        self.render();
        let render = self.verify.then(Instant::now);
        if self.last_publish.elapsed() >= Duration::from_millis(20) {
            self.publish();
        }
        if let (Some(s), Some(n), Some(h), Some(c), Some(r)) =
            (start, network, health, capture, render)
        {
            let end = Instant::now();
            for (i, pair) in [s, n, h, c, r, end].windows(2).enumerate() {
                self.proof_interval(i + 2, pair[0], pair[1]);
            }
        }
    }
    fn network(&mut self) {
        let mut bytes = [0; MAX_DATAGRAM + 1];
        self.cable.expire(mono_ns());
        for _ in 0..512 {
            let cable = self.cable.receive(&mut bytes);
            let next = if let Some(data) = cable {
                Ok(data)
            } else if let Some(socket) = &self.socket {
                socket.recv_from(&mut bytes)
            } else {
                break;
            };
            let (n, address) = match next {
                Ok(value) => {
                    if cable.is_none() {
                        self.socket_health.receive_failed_since = None;
                    }
                    value
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.socket_health.receive_failed_since = None;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                // Windows reports an earlier ICMP unreachable on the next receive; the socket is fine.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                    self.net.recv_connection_resets += 1;
                    continue;
                }
                Err(e) => {
                    self.net.recv_errors += 1;
                    self.net.last_error = Some(format!("receive: {e}"));
                    let since = self
                        .socket_health
                        .receive_failed_since
                        .get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(1) {
                        media_log!(
                            "audio-routed: media receive_failed os_error={}",
                            e.raw_os_error().unwrap_or_default()
                        );
                        self.socket = None;
                        self.socket_health.reopened = None;
                        return;
                    }
                    break;
                }
            };
            // Reserved labels never establish provenance on the OS socket.
            if cable.is_none() && address == route_control::nearby::endpoint() {
                continue;
            }
            self.net.datagrams_in += 1;
            let known = self.clocks.contains_key(&address);
            if known {
                self.last_udp.insert(address, Instant::now());
                if cable.is_none() {
                    self.socket_health.received = Instant::now();
                }
            }
            if n > MAX_DATAGRAM {
                self.oversized += 1;
                continue;
            }
            if !known && cable.is_none() {
                self.net.unknown_source += 1;
                continue;
            }
            let now = mono_ns();
            match decode(&bytes[..n]) {
                Ok(Datagram::Audio(packet)) => {
                    if let Some(receiver) = self.receivers.values_mut().find(|r| {
                        r.address == address
                            && r.engine.config().stream_id == packet.stream_id
                            && r.engine.config().format == packet.format
                    }) {
                        receiver.highest_end = receiver
                            .highest_end
                            .max(packet.sample_position + packet.frames() as u64);
                        let age = self.clocks[&address]
                            .signed_age_ns(packet.capture_ns, now)
                            .unwrap_or(0) as f64
                            / 1e6;
                        let (path, at) = if cable.is_some() {
                            (DatagramPath::direct(address), self.cable.arrival_ns())
                        } else {
                            (DatagramPath::Socket, now)
                        };
                        if !packet.retransmitted {
                            path.record(&mut receiver.stats);
                        }
                        if receiver.engine.stats_ref().rendered_frames == 0 {
                            if let Some(v) = &mut receiver.verifier {
                                v.observe_live_opening(packet.sample_position);
                            }
                        }
                        receiver.engine.receive(packet, at, age);
                        receiver.last_packet = Some(Instant::now());
                    } else if cable.is_some() {
                        self.cable.remember(address, packet);
                    }
                }
                _ if !known => self.net.unknown_source += 1,
                Ok(Datagram::Control(Control::ClockRequest { t1 })) => self.send_control(
                    address,
                    &Control::ClockReply {
                        t1,
                        t2: now,
                        t3: mono_ns(),
                    },
                ),
                Ok(Datagram::Control(Control::ClockReply { t1, t2, t3 })) => {
                    self.clocks
                        .entry(address)
                        .or_default()
                        .observe(t1, t2, t3, now);
                }
                Ok(Datagram::Control(Control::NackTimed { stream_id, packets })) => {
                    for (sequence, deadline) in packets {
                        if self.resends.len() >= 128 {
                            break;
                        }
                        if self.resends.iter().any(|(a, p, _)| {
                            *a == address && p.stream_id == stream_id && p.sequence == sequence
                        }) {
                            continue;
                        }
                        let deadline = (deadline as i128 - self.clocks[&address].offset_ns as i128)
                            .clamp(0, u64::MAX as i128)
                            as u64;
                        for source in self.sources.values() {
                            if let Some(sender) = source
                                .destinations
                                .values()
                                .find(|s| s.address == address && s.stream == stream_id)
                            {
                                if let Some(packet) = sender.cache.get(stream_id, sequence) {
                                    self.resends.push_back((address, packet, deadline));
                                }
                            }
                        }
                    }
                }
                _ => (),
            }
        }
        let (rate, capacity) = send_budget(
            self.sources
                .values()
                .flat_map(|s| s.destinations.values().map(|d| d.format)),
        );
        self.tokens = (self.tokens + self.token_time.elapsed().as_secs_f64() * rate).min(capacity);
        self.token_time = Instant::now();
        if self.last_clock.elapsed() >= Duration::from_millis(100) {
            let addresses: Vec<_> = self.clocks.keys().copied().collect();
            for address in addresses {
                self.send_control(address, &Control::Hello);
                self.send_control(address, &Control::ClockRequest { t1: mono_ns() });
            }
            self.last_clock = Instant::now();
        }
        let now = mono_ns();
        for _ in 0..self.resends.len() {
            let Some((address, packet, deadline)) = self.resends.pop_front() else {
                break;
            };
            if now >= deadline {
                continue;
            }
            if let Ok(bytes) = packet.encode() {
                if self.tokens < bytes.len() as f64 {
                    self.resends.push_back((address, packet, deadline));
                    break;
                }
                self.tokens -= bytes.len() as f64;
                let socket = self.socket.as_ref();
                let result =
                    send_datagram(&mut self.cable, socket, self.send_stall, &bytes, address);
                if address != route_control::nearby::endpoint() {
                    self.socket_health.sent(&result, &mut self.net);
                }
                if let Err(e) = result {
                    self.tokens += bytes.len() as f64;
                    if e.kind() != std::io::ErrorKind::WouldBlock {
                        self.send_errors += 1;
                    }
                    self.net.last_error = Some(format!("resend to {address}: {e}"));
                    self.resends.push_back((address, packet, deadline));
                    break;
                }
            }
        }
        let mut nacks = vec![];
        for receiver in self.receivers.values_mut() {
            if receiver.local {
                continue;
            }
            let clock = self.clocks[&receiver.address];
            let sequences = receiver.engine.nacks(now, clock.round_trip_ns as f64 / 1e6);
            for chunk in sequences.chunks(64) {
                let packets = chunk
                    .iter()
                    .map(|&sequence| {
                        (
                            sequence,
                            now + (receiver.engine.playout_remaining_ms(sequence, now).max(0.)
                                * 1e6) as u64,
                        )
                    })
                    .collect();
                nacks.push((
                    receiver.address,
                    Control::NackTimed {
                        stream_id: receiver.engine.config().stream_id,
                        packets,
                    },
                ));
            }
        }
        for (address, nack) in nacks {
            self.send_control(address, &nack);
        }
    }
    fn capture(&mut self) {
        for source in self.sources.values_mut() {
            let format = source.capture.format();
            let channels = format.channels as usize;
            let n = source.capture.read(&mut self.capture_scratch);
            if let Some(last) = &mut source.last_input {
                // Hardware clocks also deliver packets in silence. A stalled
                // device or a changed layout must not keep the microphone open
                // indefinitely or relabel samples at the old rate.
                if source.destinations.values().any(|s| s.format != format)
                    || (n == 0 && last.elapsed() > Duration::from_secs(2))
                {
                    for sender in source.destinations.values_mut() {
                        sender.receiver_unhealthy = true;
                        sender.receiver.backend["problem"] =
                            "The input stopped or changed format.".into();
                    }
                    continue;
                }
                if n != 0 {
                    *last = Instant::now();
                }
            }
            let buffer = &self.capture_scratch[..n];
            let capture_stats = source.capture.stats();
            let levels = peaks(buffer, channels);
            self.app_peaks.insert(source.app.id.clone(), levels);
            for sender in source.destinations.values_mut() {
                sender.stats.capture_frames = capture_stats.frames_captured;
                sender.stats.capture_overruns = capture_stats.overrun_frames;
                sender.stats.capture_glitches = capture_stats.glitches;
                if let Some(receiver) = self.receivers.get_mut(&sender.route.id).filter(|r| r.local)
                {
                    let gain = if source.app.muted {
                        0.
                    } else if self.backend.capture_mixes_natively(&source.app.id) {
                        1.
                    } else {
                        source.app.volume
                    };
                    let mut samples = if is_test_app(&source.app.id) {
                        Signal::default().frames(sender.position, n / channels)
                    } else {
                        buffer.to_vec()
                    };
                    for sample in &mut samples {
                        *sample *= gain;
                    }
                    if let Err(problem) = receiver.engine.receive_local(&samples, mono_ns()) {
                        sender.receiver_unhealthy = true;
                        sender.receiver.backend["problem"] = problem.into();
                        continue;
                    }
                    sender.position += (n / channels) as u64;
                    receiver.highest_end = sender.position;
                    if n > 0 {
                        receiver.last_packet = Some(Instant::now());
                    }
                    receiver.route.stats.capture_ms = source.capture_ms;
                    receiver.route.stats.packetization_ms = Some(0.);
                    receiver.route.stats.capture_frames = capture_stats.frames_captured;
                    receiver.route.stats.capture_glitches = capture_stats.glitches;
                    receiver.route.stats.capture_overruns = capture_stats.overrun_frames;
                    sender.stats.packets_sent = Some(0);
                    sender.stats.not_bit_exact = gain != 1.;
                    receiver.route.stats.source_not_bit_exact = sender.stats.not_bit_exact;
                    continue;
                }
                let socket = self.socket.as_ref();
                if socket.is_none() && sender.address != route_control::nearby::endpoint() {
                    continue;
                }
                // The authenticated route already negotiated stream/format. Sending
                // opens the UDP return path; a slow TCP report must not gate it.
                let gain = if source.app.muted {
                    0.
                } else if self.backend.capture_mixes_natively(&source.app.id) {
                    // Process-loopback already contains Windows session gain.
                    1.
                } else {
                    source.app.volume
                };
                if is_test_app(&source.app.id) {
                    let start = sender.position + sender.pending.len() as u64 / channels as u64;
                    sender.pending.extend(
                        Signal::default()
                            .frames(start, n / channels)
                            .into_iter()
                            .map(|s| s * gain),
                    );
                } else {
                    sender.pending.extend(buffer.iter().map(|s| s * gain));
                }
                let width = frames_per_packet(sender.format).unwrap() * channels;
                sender.stats.packetization_ms = Some(
                    (sender.pending.len().max(width) / channels) as f64 * 1000.
                        / sender.format.sample_rate as f64,
                );
                while sender.pending.len() >= width {
                    // Native activation can hand us an initial capture backlog.
                    // Pace it without discarding originals when the bucket is empty.
                    if self.tokens < (audio_transport::HEADER_BYTES + width * 3) as f64 {
                        break;
                    }
                    let samples: Vec<_> = sender.pending.iter().take(width).copied().collect();
                    let packet = Packet {
                        stream_id: sender.stream,
                        sequence: sender.sequence,
                        sample_position: sender.position,
                        format: sender.format,
                        capture_ns: mono_ns().saturating_sub(
                            (sender.pending.len() / channels) as u64 * 1_000_000_000
                                / sender.format.sample_rate as u64,
                        ),
                        retransmitted: false,
                        samples,
                    };
                    if let Ok((bytes, counts)) = packet.encode_counted() {
                        sender.stats.quantized_samples += counts.quantized_samples;
                        sender.stats.clipped_samples += counts.clipped_samples;
                        if self.tokens >= bytes.len() as f64 {
                            self.tokens -= bytes.len() as f64;
                            let result = send_datagram(
                                &mut self.cable,
                                socket,
                                self.send_stall,
                                &bytes,
                                sender.address,
                            );
                            if sender.address != route_control::nearby::endpoint() {
                                self.socket_health.sent(&result, &mut self.net);
                            }
                            match result {
                                Ok(path) => {
                                    path.record(&mut sender.stats);
                                    sender.stats.packets_sent =
                                        Some(sender.stats.packets_sent.unwrap_or(0) + 1)
                                }
                                Err(e) => {
                                    // Flow control leaves the original samples, sequence and
                                    // position queued. Retry even when capture has no new data.
                                    self.tokens += bytes.len() as f64;
                                    if e.kind() != std::io::ErrorKind::WouldBlock {
                                        self.send_errors += 1;
                                    }
                                    self.net.last_error =
                                        Some(format!("send audio to {}: {e}", sender.address));
                                    break;
                                }
                            }
                        } else {
                            self.net.token_drops += 1;
                        }
                    }
                    sender.pending.drain(..width);
                    sender.position += packet.frames() as u64;
                    sender.sequence += 1;
                    sender.cache.insert(packet);
                }
                let queue_ms = sender.pending.len() as f64 / channels as f64 * 1000.
                    / sender.format.sample_rate as f64;
                sender.stats.backend["send_queue_ms"] = queue_ms.into();
                if queue_ms > 2000. {
                    sender.receiver_unhealthy = true;
                    sender.receiver.backend["problem"] =
                        "The media sender cannot keep up; local playback is being restored.".into();
                }
                sender.stats.not_bit_exact = source.app.volume != 1.
                    || source.app.muted
                    || sender.stats.quantized_samples > 0
                    || sender.stats.clipped_samples > 0;
            }
        }
    }
    fn render(&mut self) {
        let output_ids: Vec<_> = self.outputs.keys().cloned().collect();
        for output_id in output_ids {
            let sink = self.outputs.get_mut(&output_id).unwrap();
            let channels = sink.format.channels as usize;
            let writable = sink.stream.writable();
            if writable == 0 {
                sink.write_blocked_since.get_or_insert_with(Instant::now);
            } else {
                sink.write_blocked_since = None;
            }
            let queued = sink.capacity.saturating_sub(writable) / channels;
            let listen = self.receivers.values().any(|r| {
                r.route.output_id == output_id && r.route.profile == Profile::Listen && !r.local
            });
            let desired = playout_frames(
                sink.format.sample_rate,
                sink.period,
                listen && !sink.low_latency,
            );
            let frames = desired
                .saturating_sub(queued)
                .min(writable / channels)
                .min(2048);
            if frames > 0 {
                let mut mixed = vec![0.; frames * channels];
                let ids: Vec<_> = self
                    .receivers
                    .iter()
                    .filter(|(_, r)| r.route.output_id == output_id)
                    .map(|(id, _)| id.clone())
                    .collect();
                let multiple = ids.len() > 1;
                let mut parts = vec![];
                for id in ids {
                    let receiver = self.receivers.get_mut(&id).unwrap();
                    let input = receiver.engine.config().format;
                    let mismatch = input.sample_rate != sink.format.sample_rate;
                    let mapped = input.channels != sink.format.channels;
                    let (converted, block) = if mismatch {
                        let converter = sink.converters.entry(id.clone()).or_insert_with(|| {
                            crate::rate::Converter::new(
                                input.sample_rate,
                                sink.format.sample_rate,
                                input.channels as usize,
                            )
                        });
                        let need = converter.needed(frames);
                        let block = receiver.engine.render(need, mono_ns());
                        converter.push(&block.samples);
                        (Some(converter.render(frames)), block)
                    } else {
                        let block = receiver.engine.render(frames, mono_ns());
                        (None, block)
                    };
                    let samples = converted.as_deref().unwrap_or(&block.samples);
                    let mapped_samples: std::borrow::Cow<'_, [f32]> = if mapped {
                        std::borrow::Cow::Owned(map_channels(
                            samples,
                            input.channels as usize,
                            channels,
                        ))
                    } else {
                        std::borrow::Cow::Borrowed(samples)
                    };
                    for (dst, src) in mixed.iter_mut().zip(mapped_samples.iter()) {
                        *dst += *src;
                    }
                    let engine_stats = receiver.engine.stats_ref();
                    // Verification follows device consumption for every path.
                    // Mixing/conversion still checks the original engine block,
                    // plus the independently observed final composed samples.
                    receiver.stats.not_bit_exact = multiple
                        || mapped
                        || mismatch
                        || engine_stats.not_bit_exact
                        || receiver.route.stats.source_not_bit_exact;
                    receiver.stats.resampling =
                        Some(mismatch || receiver.route.profile == Profile::Live);
                    receiver.stats.bit_exact = Some(!receiver.stats.not_bit_exact);
                    receiver.stats.buffer_ms =
                        Some(engine_stats.held_ms.unwrap_or(engine_stats.target_ms));
                    receiver.stats.required_ms = Some(engine_stats.required_ms);
                    receiver.stats.capture_ms = receiver.route.stats.capture_ms;
                    receiver.stats.packetization_ms = receiver.route.stats.packetization_ms;
                    receiver.stats.playout_ms =
                        Some(queued as f64 * 1000. / sink.format.sample_rate as f64);
                    receiver.stats.device_ms = Some(
                        sink.stream.latency_frames() as f64 * 1000.
                            / sink.format.sample_rate as f64,
                    );
                    if let Some(network) =
                        network_delay(receiver.local, self.clocks.get(&receiver.address))
                    {
                        update_delay(&mut receiver.stats, network);
                    } else {
                        receiver.stats.network_ms = None;
                        receiver.stats.delay_ms = None;
                    }
                    receiver.stats.jitter_ms = Some(engine_stats.lateness_p999_ms);
                    receiver.stats.packets_lost = Some(engine_stats.lost_packets);
                    receiver.stats.packets_late = Some(engine_stats.late_packets);
                    receiver.stats.dropouts = Some(engine_stats.underruns);
                    receiver.stats.concealed_frames = Some(engine_stats.concealed_frames);
                    receiver.stats.drift_ppm = Some(engine_stats.estimated_clock_difference_ppm);
                    receiver.stats.silence_corrections = Some(engine_stats.digital_corrections);
                    receiver.stats.quiet_corrections = Some(engine_stats.quiet_corrections);
                    receiver.stats.forced_corrections = Some(engine_stats.forced_corrections);
                    parts.push(VerificationPart {
                        route: id,
                        stream: receiver.engine.config().stream_id,
                        target_ms: engine_stats.target_ms,
                        source_end: receiver.highest_end,
                        block,
                    });
                }
                if multiple {
                    for sample in &mut mixed {
                        let limited = limit_mix(*sample);
                        if limited != *sample {
                            sink.limited += 1;
                        }
                        *sample = limited;
                    }
                }
                sink.peak = peaks(&mixed, channels);
                let wrote = sink.stream.write(&mixed);
                if wrote != mixed.len() {
                    sink.tap_errors += 1;
                }
                if self.verify {
                    if sink.expected.len() > 4000 {
                        sink.tap_errors += 1;
                        sink.expected.clear();
                    }
                    sink.expected.push_back(Expected {
                        samples: mixed,
                        offset: 0,
                        actual: Vec::with_capacity(frames * channels),
                        parts,
                    });
                }
            }
            Self::drain_tap(sink, &mut self.receivers);
        }
    }
    fn drain_tap(sink: &mut Sink, receivers: &mut BTreeMap<String, Receiver>) {
        let Some(tap) = sink.tap.as_mut() else {
            return;
        };
        let mut samples = [0.; 8192];
        let channels = sink.format.channels as usize;
        let frames = tap.read(&mut samples);
        sink.tap_frames += frames as u64;
        if tap.take_discontinuity() {
            sink.tap_errors += 1;
        }
        for sample in &samples[..frames * channels] {
            if !sink.synchronized {
                while let Some(expected) = sink.expected.front_mut() {
                    while expected.offset < expected.samples.len()
                        && expected.samples[expected.offset] == 0.
                    {
                        expected.actual.push(0.);
                        expected.offset += 1;
                    }
                    if expected.offset == expected.samples.len() {
                        sink.expected.pop_front();
                    } else {
                        break;
                    }
                }
                if *sample == 0. {
                    continue;
                }
                sink.synchronized = true;
            }
            let Some(expected) = sink.expected.front_mut() else {
                sink.tap_errors += 1;
                continue;
            };
            if expected.samples[expected.offset].to_bits() != sample.to_bits() {
                sink.tap_errors += 1;
            }
            expected.actual.push(*sample);
            expected.offset += 1;
            if expected.offset == expected.samples.len() {
                let mut expected = sink.expected.pop_front().unwrap();
                let direct = expected.parts.len() == 1;
                for part in expected.parts {
                    let VerificationPart {
                        route,
                        stream,
                        target_ms,
                        source_end,
                        mut block,
                    } = part;
                    if let Some(receiver) = receivers.get_mut(&route) {
                        if receiver.engine.config().stream_id == stream {
                            if let Some(verifier) = receiver.verifier.as_mut() {
                                // Facts are frozen when the block was rendered.
                                // Updating them while it waits at the device can
                                // falsely reject a valid emergency correction.
                                verifier.observe_target(target_ms);
                                if receiver.capture_frames == 0 {
                                    verifier.observe_source_end(source_end);
                                }
                                if direct && receiver.engine.config().format == sink.format {
                                    block.samples = std::mem::take(&mut expected.actual);
                                }
                                if receiver.capture_frames > 0 {
                                    check_capture(
                                        verifier,
                                        &mut receiver.capture_offset,
                                        receiver.capture_frames,
                                        source_end,
                                        &mut block,
                                    );
                                } else {
                                    verifier.check(&block);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    fn publish(&mut self) {
        self.last_publish = Instant::now();
        for sink in self.outputs.values_mut() {
            let clock = sink.stream.frames_played();
            if clock != sink.last_clock {
                sink.last_clock = clock;
                sink.clock_changed = Instant::now();
            }
        }
        let Ok(mut snapshot) = self.snapshot.try_lock() else {
            return;
        };
        snapshot.problem = self.bind_problem.clone();
        snapshot.published = Some(self.last_publish);
        snapshot.capture_owners = self
            .sources
            .iter()
            .map(|(id, source)| (id.clone(), source.app.plays_home))
            .collect();
        snapshot.capture_fast = self
            .sources
            .iter()
            .map(|(id, source)| (id.clone(), source.low_latency))
            .collect();
        snapshot.failed_until = self.failed_until.clone();
        snapshot.stats.extend(self.stopped.clone());
        self.app_peaks.retain(|id, _| self.sources.contains_key(id));
        snapshot.apps = self.app_peaks.clone();
        snapshot.reports.clear();
        snapshot.report_peers.clear();
        snapshot.udp_peers.clear();
        for receiver in self.receivers.values() {
            if let Some(time) = self.last_udp.get(&receiver.address) {
                snapshot
                    .udp_peers
                    .insert(receiver.route.source_machine_id.clone(), *time);
            }
        }
        for sender in self.sources.values().flat_map(|s| s.destinations.values()) {
            if let Some(time) = self.last_udp.get(&sender.address) {
                snapshot
                    .udp_peers
                    .insert(sender.route.destination_machine_id.clone(), *time);
            }
        }
        snapshot.apps.retain(|id, _| self.sources.contains_key(id));
        snapshot.outputs.clear();
        snapshot.warming = self.outputs.values().any(|s| s.warm_until.is_some());
        snapshot.output_formats = self
            .outputs
            .iter()
            // The next controller pass prepares a replacement off the worker.
            .filter(|(_, sink)| output_write_healthy(sink.write_blocked_since, Instant::now()))
            .map(|(id, sink)| (id.clone(), sink.format))
            .collect();
        snapshot.output_fast = self
            .outputs
            .iter()
            .map(|(id, sink)| (id.clone(), sink.low_latency))
            .collect();
        for receiver in self.receivers.values_mut() {
            let sink = &self.outputs[&receiver.route.output_id];
            let clock = self
                .clocks
                .get(&receiver.address)
                .copied()
                .unwrap_or_default();
            let engine_stats = receiver.engine.stats_ref();
            let config = receiver.engine.config();
            let starting = (engine_stats.rendered_frames as f64)
                < config.stable_seconds * config.format.sample_rate as f64;
            receiver.stats.delay_reason =
                receiver
                    .delay
                    .update(receiver.route.profile, engine_stats, starting, mono_ns());
            receiver.stats.engine = serde_json::to_value(engine_stats).unwrap_or_default();
            receiver.stats.device_frames = sink.stream.frames_played();
            receiver.stats.device_underruns = sink
                .stream
                .underruns()
                .saturating_sub(sink.underruns_at_open);
            receiver.stats.device_tap_frames = sink.tap_frames;
            receiver.stats.device_tap_errors = sink.tap_errors;
            receiver.stats.clipped_samples = sink.limited;
            receiver.stats.not_bit_exact |= sink.limited > 0;
            receiver.stats.bit_exact =
                (!receiver.verification_interrupted).then_some(!receiver.stats.not_bit_exact);
            receiver.stats.capture_frames = receiver.route.stats.capture_frames;
            receiver.stats.capture_glitches = receiver.route.stats.capture_glitches;
            receiver.stats.capture_overruns = receiver.route.stats.capture_overruns;
            receiver.stats.network_ms = network_delay(receiver.local, Some(&clock));
            receiver.stats.ceiling_ms = receiver.route.profile.ceiling_ms();
            receiver.stats.transport = json!({"cable":self.cable.stats(receiver.address),"clock_samples":clock.samples,"rtt_ms":clock.rtt_percentiles_ms(),"oversized_datagrams":self.oversized,"send_errors":self.send_errors,"datagrams_in":self.net.datagrams_in,"unknown_source":self.net.unknown_source,"recv_errors":self.net.recv_errors,"token_drops":self.net.token_drops,"last_error":self.net.last_error,"send_would_block":self.net.send_would_block,"socket_reopens":self.net.socket_reopens,"socket_reopen_errors":self.net.socket_reopen_errors,"recv_connection_resets":self.net.recv_connection_resets});
            for key in [
                "sender_cable",
                "sender_send_errors",
                "sender_token_drops",
                "sender_socket_reopens",
                "sender_send_would_block",
            ] {
                if let Some(value) = receiver.route.stats.transport.get(key) {
                    receiver.stats.transport[key] = value.clone();
                }
            }
            let examples = receiver.stats.backend["verifier_examples"].clone();
            receiver.stats.backend = json!({"device_frames":receiver.stats.device_frames,"underruns":receiver.stats.device_underruns,"digital_silence":self.backend.audibility==Audibility::DigitalSilence,"last_packet_age_ms":receiver.last_packet.map(|t|t.elapsed().as_secs_f64()*1000.),"clock_stall_ms":sink.clock_changed.elapsed().as_secs_f64()*1000.});
            receiver.stats.backend["verifier_examples"] = examples;
            receiver.stats.backend["verifier_interrupted_output_change"] =
                receiver.verification_interrupted.into();
            receiver.stats.backend["sample_rate"] = sink.format.sample_rate.into();
            receiver.stats.backend["device_period_frames"] = sink.period.into();
            receiver.stats.backend["live_output_prepared"] = sink.prepared_live.into();
            receiver.stats.backend["write_stall_ms"] = sink
                .write_blocked_since
                .map(|t| t.elapsed().as_secs_f64() * 1000.)
                .into();
            receiver.stats.backend["startup_underruns"] = sink.underruns_at_open.into();
            if self.verify {
                receiver.stats.backend["peak_us"] = json!(self.net.proof_timing);
            }
            if let Some(verifier) = &receiver.verifier {
                receiver.stats.verifier_checked_frames = verifier.result.checked_frames;
                receiver.stats.verifier_errors = verifier.result.errors;
                receiver.stats.backend["verifier_examples"] =
                    serde_json::to_value(&verifier.result.examples).unwrap_or_default();
            }
            // Verification failures invalidate the claim as well as reporting
            // a counter. Never label corrupted device samples bit-exact.
            receiver.stats.not_bit_exact |=
                receiver.stats.verifier_errors > 0 || sink.tap_errors > 0;
            receiver.stats.bit_exact =
                (!receiver.verification_interrupted).then_some(!receiver.stats.not_bit_exact);
            let healthy = receiver.last_packet.map_or(
                receiver.opened.elapsed() < Duration::from_secs(2),
                |packet| {
                    receiver_network_healthy(
                        receiver.route.profile,
                        packet.elapsed(),
                        engine_stats.buffer_depth_frames > 0,
                    )
                },
            ) && (sink.opened.elapsed() < Duration::from_secs(3)
                || sink.clock_changed.elapsed() < Duration::from_millis(500))
                && output_write_healthy(sink.write_blocked_since, Instant::now())
                && sink.tap_errors == 0;
            let mut stats = receiver.stats.clone();
            if let Some(previous) = self.history.get(&receiver.route.id) {
                accumulate(&mut stats, previous);
                stats.playout_restarts = previous.playout_restarts;
            }
            stats.backend["realtime_thread"] = self.realtime.active().into();
            snapshot
                .stats
                .insert(receiver.route.id.clone(), stats.clone());
            snapshot.report_peers.insert(
                receiver.route.id.clone(),
                receiver.route.source_machine_id.clone(),
            );
            let report = MediaReport {
                route_id: receiver.route.id.clone(),
                stream_id: receiver.engine.config().stream_id,
                healthy,
                stats,
            };
            // Notify the local sender once per new report. Don't clone every
            // receiver's diagnostic JSON on every sub-millisecond audio tick.
            if receiver.local {
                if let Some(sender) = self
                    .sources
                    .get_mut(&receiver.route.app_id)
                    .and_then(|s| s.destinations.get_mut(&report.route_id))
                {
                    sender.report(&receiver.route.source_machine_id, &report);
                }
            }
            snapshot.reports.push(report);
            snapshot
                .outputs
                .insert(receiver.route.output_id.clone(), sink.peak);
        }
        for (peer, report) in self.failures.values() {
            snapshot
                .report_peers
                .insert(report.route_id.clone(), peer.clone());
            snapshot.reports.push(report.clone());
        }
        for source in self.sources.values_mut() {
            for sender in source.destinations.values_mut() {
                let mut stats = sender.receiver.clone();
                stats.stream_id = Some(sender.stream);
                stats.test_signal = sender.stats.test_signal;
                stats.codec = "L24".into();
                stats.sample_rate = sender.format.sample_rate;
                stats.channels = sender.format.channels;
                stats.packets_sent = sender.stats.packets_sent;
                stats.quantized_samples += sender.stats.quantized_samples;
                stats.clipped_samples += sender.stats.clipped_samples;
                stats.source_not_bit_exact =
                    sender.stats.not_bit_exact || source.app.volume != 1. || source.app.muted;
                stats.not_bit_exact |= stats.source_not_bit_exact;
                stats.bit_exact = if sender.receiver.backend["verifier_interrupted_output_change"]
                    .as_bool()
                    == Some(true)
                {
                    None
                } else {
                    sender.acknowledgement.map(|_| !stats.not_bit_exact)
                };
                stats.capture_frames = sender.stats.capture_frames;
                stats.capture_ms = sender.stats.capture_ms;
                stats.packetization_ms = sender.stats.packetization_ms;
                if let Some(network) = stats.network_ms {
                    update_delay(&mut stats, network);
                }
                stats.capture_overruns = sender.stats.capture_overruns;
                stats.capture_glitches = sender.stats.capture_glitches;
                stats.backend["send_queue_ms"] = sender.stats.backend["send_queue_ms"].clone();
                stats.path.clone_from(&sender.stats.path);
                stats.direct = sender.stats.direct;
                stats.fallback_gap_ms = sender.stats.fallback_gap_ms;
                stats.transport["sender_cable"] = self.cable.stats(sender.address);
                stats.transport["sender_send_errors"] = self.send_errors.into();
                stats.transport["sender_datagrams_in"] = self.net.datagrams_in.into();
                stats.transport["sender_unknown_source"] = self.net.unknown_source.into();
                stats.transport["sender_recv_errors"] = self.net.recv_errors.into();
                stats.transport["sender_token_drops"] = self.net.token_drops.into();
                stats.transport["sender_socket_reopens"] = self.net.socket_reopens.into();
                stats.transport["sender_socket_reopen_errors"] =
                    self.net.socket_reopen_errors.into();
                stats.transport["sender_send_would_block"] = self.net.send_would_block.into();
                stats.transport["sender_last_error"] = self.net.last_error.clone().into();
                if let Some(events) = self.events.get(&sender.route.id) {
                    stats.events = events.clone();
                }
                snapshot.stats.insert(sender.route.id.clone(), stats);
            }
        }
    }
}
// output_ms retains its v1 meaning (playout plus device). New fields separate
// those terms without changing the sum older Inspector clients already graph.
fn network_delay(local: bool, clock: Option<&ClockEstimate>) -> Option<f64> {
    if local {
        Some(0.)
    } else {
        clock
            .filter(|c| c.samples > 0)
            .map(|c| c.round_trip_ns as f64 / 2e6)
    }
}
fn update_delay(stats: &mut Stats, network_ms: f64) {
    stats.network_ms = Some(network_ms);
    stats.output_ms = stats
        .playout_ms
        .zip(stats.device_ms)
        .map(|(q, d)| q + d)
        .or(stats.output_ms);
    stats.delay_ms = stats.buffer_ms.zip(stats.output_ms).map(|(b, o)| {
        stats.capture_ms.unwrap_or(0.) + stats.packetization_ms.unwrap_or(0.) + network_ms + b + o
    });
}
fn playout_frames(rate: u32, period: u32, listen: bool) -> usize {
    if listen {
        (rate / 10) as usize
    } else {
        period.saturating_add(rate / 500).max(rate / 500) as usize
    }
}
fn map_channels(samples: &[f32], input: usize, output: usize) -> Vec<f32> {
    if input == output {
        return samples.to_vec();
    }
    let mut mapped = vec![0.; samples.len() / input * output];
    for (source, destination) in samples
        .chunks_exact(input)
        .zip(mapped.chunks_exact_mut(output))
    {
        if output == 1 {
            destination[0] = if input == 1 {
                source[0]
            } else {
                (source[0] + source[1]) * 0.5
            };
        } else if input == 1 {
            destination[0] = source[0];
            destination[1] = source[0];
        } else {
            let common = input.min(output);
            destination[..common].copy_from_slice(&source[..common]);
        }
    }
    mapped
}
fn limit_mix(sample: f32) -> f32 {
    const THRESHOLD: f32 = 0.9;
    if sample.abs() <= THRESHOLD {
        sample
    } else {
        sample.signum()
            * (THRESHOLD
                + (1. - THRESHOLD) * ((sample.abs() - THRESHOLD) / (1. - THRESHOLD)).tanh())
    }
}
fn send_budget(formats: impl Iterator<Item = Format>) -> (f64, f64) {
    let originals: f64 = formats
        .map(|f| {
            let frames = frames_per_packet(f).unwrap_or(1) as f64;
            f.sample_rate as f64 * (f.channels as f64 * 3. + 64. / frames)
        })
        .sum();
    let rate = originals * 1.25 + 128_000.; // headroom plus independent resend allowance
    (rate, (rate * 0.1).max(32_000.))
}
fn output_write_healthy(blocked_since: Option<Instant>, now: Instant) -> bool {
    blocked_since.is_none_or(|since| now.duration_since(since) < Duration::from_secs(2))
}
fn receiver_network_healthy(profile: Profile, last_audio: Duration, buffered: bool) -> bool {
    // Listen and Watch can temporarily exhaust their buffers on a busy link. Keep the
    // existing engine while originals catch up, rather than turning a short
    // concealment into a new safety-buffer startup plus R2 backoff. Three
    // seconds matches peer UDP liveness; a device failure is still immediate.
    buffered
        || last_audio
            < if matches!(profile, Profile::Listen | Profile::Watch) {
                Duration::from_secs(3)
            } else {
                Duration::from_millis(500)
            }
}
fn acknowledgement_grace(stats: &Stats) -> Duration {
    let buffered_ms = stats.engine["buffer_depth_ms"].as_f64().unwrap_or(0.);
    Duration::from_secs_f64(((buffered_ms + stats.output_ms.unwrap_or(0.) + 50.).max(600.)) / 1000.)
}
fn accumulate(total: &mut Stats, part: &Stats) {
    // Keep examples across stream generations: a restart must not erase the
    // evidence for errors still counted in cumulative stats.
    let mut examples = part.backend["verifier_examples"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    examples.extend(
        total.backend["verifier_examples"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    );
    examples.truncate(16);
    if !examples.is_empty() {
        total.backend["verifier_examples"] = examples.into();
    }
    total.verifier_checked_frames += part.verifier_checked_frames;
    total.verifier_errors += part.verifier_errors;
    total.device_tap_frames += part.device_tap_frames;
    total.device_tap_errors += part.device_tap_errors;
    total.device_underruns += part.device_underruns;
    total.concealed_frames =
        Some(total.concealed_frames.unwrap_or(0) + part.concealed_frames.unwrap_or(0));
    total.dropouts = Some(total.dropouts.unwrap_or(0) + part.dropouts.unwrap_or(0));
    if total.verifier_errors > 0 || total.device_tap_errors > 0 {
        total.not_bit_exact = true;
        total.bit_exact = Some(false);
    }
}
fn check_capture(
    verifier: &mut Verifier,
    offset: &mut Option<u64>,
    frames: u64,
    source_end: u64,
    block: &mut RenderBlock,
) {
    if block.priming {
        return;
    }
    let channels = 2;
    if offset.is_none() {
        let Some(start) = block
            .samples
            .chunks_exact(channels)
            .position(|f| f.iter().any(|s| *s != 0.))
        else {
            return;
        };
        *offset = Some(block.source_start + start as u64);
        block.samples.drain(..start * channels);
        block.source_start += start as u64;
    }
    let origin = offset.unwrap();
    if block.source_start < origin || block.source_start - origin >= frames {
        return;
    }
    verifier.observe_source_end(source_end.saturating_sub(origin));
    block.source_start -= origin;
    block
        .samples
        .truncate((frames - block.source_start) as usize * channels);
    for (start, _) in &mut block.concealed {
        *start = start.saturating_sub(origin);
    }
    if let Some(correction) = &mut block.correction {
        correction.source_frame = correction.source_frame.saturating_sub(origin);
    }
    if let Some(fade) = &mut block.crossfade {
        fade.original_start = fade.original_start.saturating_sub(origin);
        fade.mapped_start = fade.mapped_start.saturating_sub(origin);
    }
    verifier.check(block);
}
fn peaks(samples: &[f32], channels: usize) -> [f32; 2] {
    let mut peak = [0f32; 2];
    for frame in samples.chunks_exact(channels) {
        for c in 0..2 {
            peak[c] = peak[c].max(frame[c.min(channels - 1)].abs());
        }
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn end_to_end_delay_includes_capture_packet_wait_and_separate_device() {
        let mut stats = Stats {
            capture_ms: Some(30.),
            packetization_ms: Some(4.),
            buffer_ms: Some(20.),
            playout_ms: Some(6.),
            device_ms: Some(10.),
            ..Stats::default()
        };
        update_delay(&mut stats, 3.);
        assert_eq!(stats.output_ms, Some(16.));
        assert_eq!(stats.delay_ms, Some(73.));
        let mut old: Stats = serde_json::from_str(r#"{"buffer_ms":20,"output_ms":16}"#).unwrap();
        assert_eq!(old.capture_ms, None);
        assert_eq!(old.device_ms, None);
        update_delay(&mut old, 3.);
        assert_eq!(old.output_ms, Some(16.));
        assert_eq!(old.delay_ms, Some(39.));
    }
    pub(super) struct FrozenRender(pub(super) Instant);
    impl RenderStream for FrozenRender {
        fn format(&self) -> Format {
            Format::DEFAULT
        }
        fn writable(&self) -> usize {
            0
        }
        fn write(&mut self, _: &[f32]) -> usize {
            0
        }
        fn frames_played(&self) -> u64 {
            (self.0.elapsed().as_secs_f64() * 48000.) as u64
        }
        fn latency_frames(&self) -> u32 {
            0
        }
        fn underruns(&self) -> u64 {
            0
        }
    }
    #[test]
    fn live_output_warmup_expires_silently_or_supplies_an_approved_stream() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let backend = Shared::create("null", false, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, "127.0.0.1:0".parse().unwrap(), false, 0, true).unwrap();
        let (_, mut source, mut route) = fixture(peer.local_addr().unwrap().port());
        source.id = route.source_machine_id.clone();
        route.profile = Profile::Live;
        route.output_id = "null:timer".into();
        engine.warm_live_output("unknown");
        assert!(!engine.snapshot.lock().unwrap().warming);
        engine.warm_live_output(&route.output_id);
        assert!(engine.snapshot.lock().unwrap().warming);
        assert!(engine.media_reports().is_empty());
        assert!(engine.snapshot.lock().unwrap().capture_owners.is_empty());
        let deadline = Instant::now() + Duration::from_secs(3);
        while engine.snapshot.lock().unwrap().warming {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(engine.snapshot.lock().unwrap().output_formats.is_empty());
        engine.warm_live_output(&route.output_id);
        route.stats.stream_id = Some(77);
        route.stats.sample_rate = 48000;
        route.stats.channels = 2;
        engine.receive(&route, &source).unwrap();
        assert_eq!(engine.stats(&route).backend["live_output_prepared"], true);
        assert!(!engine.snapshot.lock().unwrap().warming);
        engine.stop(&route).unwrap();
        assert!(engine.snapshot.lock().unwrap().output_formats.is_empty());
    }
    #[test]
    fn advancing_but_full_output_reports_failure_and_reopens() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let backend = Shared::create("null", false, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, "127.0.0.1:0".parse().unwrap(), false, 0, true).unwrap();
        let (_, mut source, mut route) = fixture(peer.local_addr().unwrap().port());
        source.id = route.source_machine_id.clone();
        route.output_id = "null:timer".into();
        route.stats.stream_id = Some(77);
        route.stats.sample_rate = 48000;
        route.stats.channels = 2;
        engine.receive(&route, &source).unwrap();
        engine
            .tx
            .send(Job::FreezeOutput(route.output_id.clone()))
            .unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        loop {
            if engine.media_reports().iter().any(|r| {
                !r.healthy && r.stats.backend["write_stall_ms"].as_f64().unwrap_or(0.) >= 2000.
            }) {
                break;
            }
            assert!(
                Instant::now() < until,
                "a full output with an advancing clock stayed healthy"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!engine
            .snapshot
            .lock()
            .unwrap()
            .output_formats
            .contains_key(&route.output_id));
        engine.receive(&route, &source).unwrap();
        assert!(engine.media_reports().iter().all(|r| r.healthy));
        assert!(engine
            .snapshot
            .lock()
            .unwrap()
            .output_formats
            .contains_key(&route.output_id));
        assert_eq!(engine.stats(&route).stream_id, Some(77));
    }
    fn fixture(port: u16) -> (App, Machine, Route) {
        let app = App {
            icon_id: None,
            plays_home: true,
            machine_id: "source".into(),
            id: TEST_APP.into(),
            name: "Test".into(),
            category: "music".into(),
            profile: Profile::Listen,
            volume: 1.,
            muted: false,
            private: false,
            is_playing: true,
            temporary: false,
            level_left: 0.,
            level_right: 0.,
        };
        let destination = Machine {
            media_available: None,
            console_locked: false,
            network: None,
            id: "peer".into(),
            name: "Peer".into(),
            platform: "test".into(),
            address: "127.0.0.1".into(),
            online: true,
            enabled: true,
            connected: true,
            is_self: false,
            user_id: "test".into(),
            mac_address: None,
            link: "test".into(),
            control_port: 1,
            media_port: port,
        };
        let route = Route {
            id: "route".into(),
            source_machine_id: app.machine_id.clone(),
            app_id: app.id.clone(),
            destination_machine_id: destination.id.clone(),
            output_id: "default".into(),
            profile: Profile::Listen,
            follow_default_output: false,
            home_output_id: None,
            home_follows_default: false,
            process_generation: None,
            state: "active".into(),
            retry_after_ms: None,
            effective_machine_id: destination.id.clone(),
            effective_output_id: "default".into(),
            stats: Stats::default(),
            problems: vec![],
        };
        (app, destination, route)
    }
    #[test]
    fn home_choice_reopens_one_capture_and_keeps_fanout() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let backend = Shared::create("null", true, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, "127.0.0.1:0".parse().unwrap(), false, 0, true).unwrap();
        let (mut app, machine, route) = fixture(peer.local_addr().unwrap().port());
        let mut second = route.clone();
        second.id = "second".into();
        let plan = [(route.clone(), machine.clone()), (second, machine)];
        for home in [false, true, false] {
            app.plays_home = home;
            let results = engine.sync_app(&app, &plan);
            assert!(results.iter().all(|r| r.1.is_ok()), "{results:?}");
            assert_eq!(
                engine.snapshot.lock().unwrap().capture_owners.get(&app.id),
                Some(&home)
            );
            assert!(engine.stats(&route).stream_id.is_some());
        }
    }
    #[test]
    fn replacing_output_preserves_playout_buffer_and_stream() {
        let reserved = UdpSocket::bind("127.0.0.1:0").unwrap();
        let bind = reserved.local_addr().unwrap();
        drop(reserved);
        let backend = Shared::create("null", true, Audibility::DigitalSilence).unwrap();
        let mut engine = RealEngine::new(backend, bind, false, 0, true).unwrap();
        let (app, mut machine, mut route) = fixture(bind.port());
        machine.id = app.machine_id.clone();
        route.destination_machine_id = machine.id.clone();
        route.output_id = "null:timer".into();
        let plan = [(route.clone(), machine)];
        assert!(engine.sync_app(&app, &plan)[0].1.is_ok());
        thread::sleep(Duration::from_millis(1100));
        let before = engine.stats(&route);
        assert_eq!(before.path, "local");
        assert_eq!(before.packets_sent, Some(0));
        assert_eq!(before.network_ms, Some(0.));
        assert!(before.buffer_ms.unwrap() < 20., "{before:?}");
        // A new native output format/device requires a prepared replacement.
        engine.snapshot.lock().unwrap().output_formats.clear();
        assert!(engine.sync_app(&app, &plan)[0].1.is_ok());
        thread::sleep(Duration::from_millis(100));
        let after = engine.stats(&route);
        assert_eq!(before.stream_id, after.stream_id);
        assert_eq!(after.playout_restarts, 0);
        assert_eq!(after.path, "local");
        assert!(
            after.engine["rendered_frames"].as_u64().unwrap()
                > before.engine["rendered_frames"].as_u64().unwrap()
        );
    }
    #[test]
    fn local_fanout_survives_a_blocked_socket_and_sends_no_datagrams() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let backend = Shared::create("null", true, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, "127.0.0.1:0".parse().unwrap(), false, 0, true).unwrap();
        let (app, mut machine, mut route) = fixture(listener.local_addr().unwrap().port());
        machine.id = app.machine_id.clone();
        machine.address = "no-network-needed".into();
        route.destination_machine_id = machine.id.clone();
        route.output_id = "null:timer".into();
        let mut second = route.clone();
        second.id = "second-local".into();
        let plan = [(route.clone(), machine.clone()), (second.clone(), machine)];
        engine.inject_send_stall(Duration::from_secs(30));
        let result = engine.sync_app(&app, &plan);
        assert!(result.iter().all(|r| r.1.is_ok()), "{result:?}");
        let seconds = std::env::var("AAAS_LOCAL_PROOF_SECONDS")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(3.3)
            .clamp(3.3, 120.);
        thread::sleep(Duration::from_secs_f64(seconds));
        for route in [&route, &second] {
            let stats = engine.stats(route);
            assert_eq!(stats.path, "local", "{stats:?}");
            assert_eq!(stats.packetization_ms, Some(0.));
            assert_eq!(stats.packets_sent, Some(0));
            assert!(
                stats.engine["rendered_frames"].as_u64().unwrap() > 48000,
                "{stats:?}"
            );
            assert_eq!(stats.device_tap_errors, 0, "{stats:?}");
            assert_eq!(stats.verifier_errors, 0, "{stats:?}");
            println!("local route={} seconds={seconds} capture_ms={:?} network_ms={:?} buffer_ms={:?} playout_ms={:?} device_ms={:?} delay_ms={:?} concealed={:?} device_underruns={} realtime={}", route.id, stats.capture_ms, stats.network_ms, stats.buffer_ms, stats.playout_ms, stats.device_ms, stats.delay_ms, stats.concealed_frames, stats.device_underruns, stats.backend["realtime_thread"]);
        }
        assert!(listener.recv(&mut [0u8; 1200]).is_err());
    }
    #[test]
    fn local_samples_keep_float_bits_and_report_short_mixed_blocks() {
        let input = [f32::from_bits(0x3eaaaaab), -0.0, 0.12345679, -0.25];
        let mut local = Playout::new(Config::local(
            audio_engine::Profile::Listen,
            1,
            Format::DEFAULT,
        ))
        .unwrap();
        local.receive_local(&input, 0).unwrap();
        let first = local.render(1, 4_000_000);
        let second = local.render(1, 4_000_000);
        assert_eq!(first.source_start, 0);
        assert_eq!(second.source_start, 1);
        let actual: Vec<_> = first
            .samples
            .iter()
            .chain(&second.samples)
            .map(|s| s.to_bits())
            .collect();
        assert_eq!(actual, input.map(f32::to_bits));
        assert_eq!(local.stats().underruns, 0);
        local.render(1, 4_000_000);
        assert_eq!(local.stats().underruns, 1);
        assert_eq!(local.stats().concealed_frames, 1);
        assert_eq!(playout_frames(48000, 480, false), 576);
        assert_eq!(playout_frames(48000, 128, false), 224);
        assert_eq!(playout_frames(48000, 480, true), 4800);
    }
    #[test]
    fn negotiated_sender_sends_audio_without_any_tcp_acknowledgement() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let backend = Shared::create("null", true, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, "127.0.0.1:0".parse().unwrap(), false, 0, true).unwrap();
        let (app, destination, route) = fixture(peer.local_addr().unwrap().port());
        engine.inject_send_stall(Duration::from_millis(100));
        assert!(engine.sync_app(&app, &[(route, destination)])[0].1.is_ok());
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut bytes = [0; MAX_DATAGRAM];
        loop {
            let n = peer.recv(&mut bytes).unwrap();
            if let Ok(Datagram::Audio(packet)) = decode(&bytes[..n]) {
                assert!(packet.frames() > 0);
                assert_eq!(
                    packet.sequence, 0,
                    "flow control dropped the first original"
                );
                assert_eq!(packet.sample_position, 0);
                assert_eq!(packet.samples, Signal::default().frames(0, packet.frames()));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "audio must not wait for a TCP report"
            );
        }
    }
    #[test]
    fn occupied_media_port_recovers_without_restarting_the_engine() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = occupied.local_addr().unwrap();
        let backend = Shared::create("null", false, Audibility::DigitalSilence).unwrap();
        let mut engine = RealEngine::new(backend, address, false, 0, true).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while engine.runtime_problem().is_none() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(engine.runtime_problem().is_some());
        let (app, destination, mut route) = fixture(60001);
        route.source_machine_id = app.machine_id.clone();
        route.destination_machine_id = destination.id.clone();
        // No stream, capture or render should be opened while bind is failing.
        for profile in [Profile::Watch, Profile::Live] {
            route.profile = profile;
            assert!(
                engine.sync_app(&app, &[(route.clone(), destination.clone())])[0]
                    .1
                    .is_err()
            );
            let mut incoming = route.clone();
            incoming.stats.stream_id = Some(123);
            assert!(engine.receive(&incoming, &destination).is_err());
            let snapshot = engine.snapshot.lock().unwrap();
            assert!(snapshot.capture_owners.is_empty());
            assert!(snapshot.output_formats.is_empty());
            assert!(snapshot.stats.is_empty());
        }
        drop(occupied);
        while engine.runtime_problem().is_some() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(engine.runtime_problem().is_none());
        assert!(
            UdpSocket::bind(address).is_err(),
            "the engine must own the recovered port"
        );
    }
    #[test]
    fn idle_worker_failure_is_visible_and_rebinds_after_contention() {
        let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = probe.local_addr().unwrap();
        drop(probe);
        let backend = Shared::create("null", false, Audibility::DigitalSilence).unwrap();
        let engine = RealEngine::new(backend, address, false, 0, true).unwrap();
        assert!(engine.runtime_problem().is_none());
        engine.tx.send(Job::Crash).unwrap();
        let until = Instant::now() + Duration::from_secs(6);
        while engine.runtime_problem().is_none() {
            assert!(Instant::now() < until, "worker loss went unnoticed");
            thread::sleep(Duration::from_millis(10));
        }
        let occupied = UdpSocket::bind(address).unwrap();
        while !engine
            .runtime_problem()
            .is_some_and(|p| p.contains("Could not open"))
        {
            assert!(Instant::now() < until, "worker did not attempt a rebind");
            thread::sleep(Duration::from_millis(10));
        }
        drop(occupied);
        while engine.runtime_problem().is_some() {
            assert!(Instant::now() < until, "idle worker never recovered");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(UdpSocket::bind(address).is_err());
    }
    #[test]
    fn network_delay_requires_an_exchange_and_reports_half_rtt() {
        assert_eq!(network_delay(false, None), None);
        let mut clock = ClockEstimate::default();
        assert_eq!(network_delay(false, Some(&clock)), None);
        assert_eq!(network_delay(true, None), Some(0.));
        assert!(clock.observe(1_000_000, 3_000_000, 3_000_000, 5_000_000));
        assert_eq!(network_delay(false, Some(&clock)), Some(2.));
    }
    #[test]
    fn occupied_socket_blocks_remote_copy_but_keeps_local_copy_playing() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let backend = Shared::create("null", true, Audibility::DigitalSilence).unwrap();
        let mut engine =
            RealEngine::new(backend, occupied.local_addr().unwrap(), false, 0, true).unwrap();
        let (app, remote, route) = fixture(60001);
        let mut local = remote.clone();
        local.id = app.machine_id.clone();
        let mut local_route = route.clone();
        local_route.id = "local-copy".into();
        local_route.destination_machine_id = local.id.clone();
        local_route.output_id = "null:timer".into();
        let results = engine.sync_app(
            &app,
            &[(route.clone(), remote), (local_route.clone(), local)],
        );
        assert!(results.iter().find(|r| r.0 == route.id).unwrap().1.is_err());
        assert!(results
            .iter()
            .find(|r| r.0 == local_route.id)
            .unwrap()
            .1
            .is_ok());
        thread::sleep(Duration::from_millis(50));
        let local_stats = engine.stats(&local_route);
        assert_eq!(local_stats.path, "local");
        assert_eq!(local_stats.network_ms, Some(0.));
        assert!(local_stats.stream_id.is_some());
        assert_eq!(local_stats.playout_restarts, 0);
        assert!(engine.stats(&route).stream_id.is_none());
    }
    #[test]
    fn injected_local_address_change_rebinds_without_restarting_worker() {
        let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
        let first = probe.local_addr().unwrap();
        drop(probe);
        let second = SocketAddr::new("127.0.0.2".parse().unwrap(), first.port());
        let backend = Shared::create("null", false, Audibility::DigitalSilence).unwrap();
        let engine = RealEngine::new(backend, first, false, 0, true).unwrap();
        for address in [second, first] {
            engine.tx.send(Job::Rebind(address)).unwrap();
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if UdpSocket::bind(address).is_err() {
                    break;
                }
                assert!(Instant::now() < until, "media socket did not rebind");
                thread::sleep(Duration::from_millis(10));
            }
            assert!(engine.runtime_problem().is_none());
        }
    }
    #[test]
    fn channel_mapping_and_mixed_limiter_preserve_unmodified_samples() {
        assert_eq!(
            map_channels(&[0.25, -0.5], 2, 6),
            vec![0.25, -0.5, 0., 0., 0., 0.]
        );
        assert_eq!(map_channels(&[0.25, -0.5], 2, 1), vec![-0.125]);
        assert_eq!(map_channels(&[0.25], 1, 2), vec![0.25, 0.25]);
        for value in [-0.9f32, -0.1, 0., 0.25, 0.9] {
            assert_eq!(limit_mix(value).to_bits(), value.to_bits());
        }
        assert!(limit_mix(1.2) < 1. && limit_mix(1.2) > 0.9);
        let format = Format::DEFAULT;
        let (three_rate, capacity) = send_budget([format; 3].into_iter());
        assert!(three_rate > 3. * 48000. * 6. * 1.25);
        assert!(capacity >= three_rate * 0.1);
    }
    #[test]
    fn fallback_does_not_claim_direct_cable_delivery() {
        let mut stats = Stats::default();
        DatagramPath::Cable.record(&mut stats);
        assert_eq!(stats.path, "wireguard-cable");
        assert_eq!(stats.direct, Some(true));
        DatagramPath::Socket.record(&mut stats);
        assert_eq!(stats.path, "tailnet");
        assert_eq!(stats.direct, None);
    }
    #[test]
    fn socket_heals_only_after_sustained_failure_and_obeys_cooldown() {
        let mut health = SocketHealth::new();
        let start = health.received;
        let mut counters = NetCounters::default();
        health.sent(&Ok(DatagramPath::Socket), &mut counters);
        health.sent(&Err(std::io::ErrorKind::WouldBlock.into()), &mut counters);
        let blocked = health.blocked_since.unwrap();
        health.sent(&Ok(DatagramPath::Cable), &mut counters);
        assert!(!health.needs_reopen(true, blocked + Duration::from_secs(9)));
        assert!(health.needs_reopen(true, blocked + Duration::from_secs(10)));
        // Even a long send stall is flow control while return traffic arrives.
        health.received = blocked + Duration::from_secs(29);
        assert!(!health.needs_reopen(true, blocked + Duration::from_secs(30)));
        health.sent(&Ok(DatagramPath::Socket), &mut counters);
        assert!(!health.needs_reopen(true, start + Duration::from_secs(60)));
        health.blocked_since = Some(start);
        health.received = start;
        assert!(!health.needs_reopen(false, start + Duration::from_secs(60)));
        health.reopened = Some(start + Duration::from_secs(30));
        assert!(!health.needs_reopen(true, start + Duration::from_secs(39)));
        assert!(health.needs_reopen(true, start + Duration::from_secs(40)));
        assert_eq!(counters.send_would_block, 1);
    }
    #[test]
    fn socket_that_never_sent_reopens_after_two_seconds_even_with_return_traffic() {
        let mut health = SocketHealth::new();
        let mut counters = NetCounters::default();
        health.sent(&Ok(DatagramPath::Cable), &mut counters);
        assert!(health.first_send.is_none());
        health.sent(&Err(std::io::ErrorKind::WouldBlock.into()), &mut counters);
        let first = health.first_send.unwrap();
        health.sent(&Ok(DatagramPath::Cable), &mut counters);
        health.received = first + Duration::from_secs(1);
        assert!(!health.needs_reopen(true, first + Duration::from_millis(1999)));
        assert!(health.needs_reopen(true, first + Duration::from_secs(2)));
        assert!(!health.needs_reopen(false, first + Duration::from_secs(2)));
        health.reopened = Some(first + Duration::from_secs(2));
        assert!(!health.needs_reopen(true, first + Duration::from_secs(11)));
        assert!(health.needs_reopen(true, first + Duration::from_secs(12)));
        health.sent(&Ok(DatagramPath::Socket), &mut counters);
        assert!(!health.needs_reopen(true, first + Duration::from_secs(12)));
    }
    #[test]
    fn full_output_is_unhealthy_after_two_seconds_even_with_an_advancing_clock() {
        let start = Instant::now();
        assert!(output_write_healthy(None, start + Duration::from_secs(10)));
        assert!(output_write_healthy(
            Some(start),
            start + Duration::from_millis(1999)
        ));
        assert!(!output_write_healthy(
            Some(start),
            start + Duration::from_secs(2)
        ));
        // A writable observation clears the timer; ordinary queue pressure is healthy.
        assert!(output_write_healthy(None, start + Duration::from_secs(2)));
    }
    #[test]
    fn receiver_reports_can_bridge_a_burst_while_listen_audio_is_buffered() {
        let mut stats = Stats::default();
        assert_eq!(acknowledgement_grace(&stats), Duration::from_millis(600));
        stats.engine = json!({"buffer_depth_ms": 700.});
        stats.output_ms = Some(30.);
        assert_eq!(acknowledgement_grace(&stats), Duration::from_millis(780));
    }
    #[test]
    fn listen_congestion_does_not_turn_short_concealment_into_restart_and_backoff() {
        assert!(receiver_network_healthy(
            Profile::Listen,
            Duration::from_millis(1500),
            false
        ));
        assert!(!receiver_network_healthy(
            Profile::Listen,
            Duration::from_secs(3),
            false
        ));
        assert!(receiver_network_healthy(
            Profile::Listen,
            Duration::from_secs(3),
            true
        ));
        assert!(receiver_network_healthy(
            Profile::Watch,
            Duration::from_millis(600),
            false
        ));
        assert!(!receiver_network_healthy(
            Profile::Watch,
            Duration::from_secs(3),
            false
        ));
        assert!(!receiver_network_healthy(
            Profile::Live,
            Duration::from_millis(501),
            false
        ));
    }
    #[test]
    fn verification_evidence_and_failed_claim_survive_stream_restarts() {
        let previous = Stats {
            verifier_errors: 1,
            backend: json!({"verifier_examples":[{"classification":"altered","expected_source_frame":12}]}),
            ..Stats::default()
        };
        let mut current = Stats {
            bit_exact: Some(true),
            backend: json!({}),
            ..Stats::default()
        };
        accumulate(&mut current, &previous);
        assert_eq!(current.verifier_errors, 1);
        assert_eq!(
            current.backend["verifier_examples"][0]["expected_source_frame"],
            12
        );
        assert_eq!(current.bit_exact, Some(false));
        assert!(current.not_bit_exact);
    }
    #[test]
    fn low_capture_verifier_aligns_initial_zeros_and_rejects_corrupt_device_samples() {
        let signal = Signal {
            mode: audio_harness::SignalMode::LowMusic,
            ..Signal::default()
        };
        let mut verifier = Verifier::new(signal, audio_engine::Profile::Listen);
        let mut offset = None;
        let mut samples = vec![0.; 40];
        samples.extend(signal.frames(0, 100));
        let mut block = RenderBlock {
            samples,
            source_start: 0,
            source_fraction: 0.,
            source_step: 1.,
            crossfade: None,
            correction: None,
            concealed: vec![],
            priming: false,
        };
        check_capture(&mut verifier, &mut offset, 200, 220, &mut block);
        assert_eq!(offset, Some(20));
        assert_eq!(verifier.result.checked_frames, 100);
        assert_eq!(verifier.result.errors, 0);
        block.source_start = 120;
        block.samples = signal.frames(100, 100);
        block.samples[40] += 1. / 8_388_608.;
        check_capture(&mut verifier, &mut offset, 200, 220, &mut block);
        assert!(
            verifier.result.errors > 0,
            "a device-side L24 error must fail independently of the sender"
        );
    }
}
