use crate::{
    journal::{self, Journal, Undo},
    platform::*,
    policy::{self, Policy},
    stream,
};
use audio_types::*;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{
            AtomicU64, AtomicU8,
            Ordering::{AcqRel, Relaxed},
        },
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::{implement, Interface, Ref, BOOL, GUID, PCWSTR},
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{Endpoints::IAudioMeterInformation, *},
        System::Com::CLSCTX_ALL,
    },
};

pub(crate) type Errors = Arc<Mutex<Vec<BackendError>>>;
pub(crate) fn report(errors: &Errors, e: BackendError) {
    if let Ok(mut list) = errors.lock() {
        if list.len() == 64 {
            list.remove(0);
        }
        list.push(e);
    }
}
fn virtual_output(outputs: &[OutputInfo]) -> Option<&OutputInfo> {
    outputs.iter().filter(|o| o.is_virtual).min_by_key(|o| {
        !o.display_name
            .to_lowercase()
            .contains("steam streaming speakers")
    })
}
fn app_label(app: &AppId) -> String {
    let name = app
        .0
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&app.0)
        .trim_end_matches(".exe");
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_else(|| "This app".into())
}
type Callback = Arc<dyn Fn(BackendEvent) + Send + Sync>;
type Job = Box<dyn FnOnce(&mut Mixer) + Send>;
enum Command {
    Run(Job),
    Changed,
    Stop,
}
const SESSION_DIRTY: u8 = 1;
const OUTPUT_DIRTY: u8 = 2;
const POLICY_TICK: Duration = Duration::from_millis(200);
const SAFETY_POLL: Duration = Duration::from_secs(5);

// COM callbacks never enumerate or call subscribers. Mark stale before waking
// the MTA so even a command already queued ahead of Changed sees fresh data.
#[derive(Clone)]
struct Invalidation {
    dirty: Arc<AtomicU8>,
    wake: mpsc::Sender<Command>,
    events: mpsc::Sender<BackendEvent>,
}
impl Invalidation {
    fn changed(&self, flags: u8, event: BackendEvent) {
        if flags != 0 && self.dirty.fetch_or(flags, AcqRel) == 0 {
            let _ = self.wake.send(Command::Changed);
        }
        let _ = self.events.send(event);
    }
}
fn release_lease(tx: &mpsc::Sender<Command>, lease: u64) {
    let (reply, receive) = mpsc::sync_channel(1);
    if tx
        .send(Command::Run(Box::new(move |m| {
            m.leases.remove(&lease);
            let result = m.apply();
            if let Err(e) = &result {
                report(&m.errors, e.clone());
            }
            let _ = reply.send(result);
        })))
        .is_ok()
    {
        // Restoration remains queued on the MTA if its driver is slow.
        let _ = receive.recv_timeout(Duration::from_millis(50));
    }
}
pub struct WindowsBackend {
    tx: mpsc::Sender<Command>,
    worker: Mutex<Option<JoinHandle<()>>>,
    callbacks: Arc<Mutex<Vec<Callback>>>,
    errors: Errors,
    next_lease: AtomicU64,
}
pub type MeterSnapshot = (BTreeMap<AppId, [f32; 2]>, BTreeMap<OutputId, [f32; 2]>);
impl WindowsBackend {
    /// Read-only session and endpoint peaks. No capture, render or mixer change.
    pub fn meter_snapshot(&self) -> Result<MeterSnapshot, BackendError> {
        self.call(|m| {
            m.sample_meters();
            Ok(m.peaks.clone())
        })
    }
    pub fn new() -> Result<Self, BackendError> {
        Self::new_inner(true)
    }
    #[cfg(feature = "test-support")]
    pub fn test_without_recovery() -> Result<Self, BackendError> {
        Self::new_inner(false)
    }
    /// Exercise our callback and subscriber path without changing an OS endpoint.
    #[cfg(feature = "test-support")]
    pub fn test_endpoint_notifications(&self) -> Result<(), BackendError> {
        self.call(|m| {
            (|| unsafe {
                m.notification.OnDeviceAdded(PCWSTR::null())?;
                m.notification.OnDeviceRemoved(PCWSTR::null())?;
                m.notification
                    .OnDeviceStateChanged(PCWSTR::null(), DEVICE_STATE_DISABLED)?;
                m.notification
                    .OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null())
            })()
            .map_err(|e| error("exercise endpoint callbacks", e))
        })
    }
    fn new_inner(recover_enabled: bool) -> Result<Self, BackendError> {
        let (tx, rx) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let (events, incoming) = mpsc::channel::<BackendEvent>();
        let callbacks = Arc::new(Mutex::new(Vec::<Callback>::new()));
        let listeners = callbacks.clone();
        thread::Builder::new()
            .name("wasapi-notifications".into())
            .spawn(move || {
                while let Ok(event) = incoming.recv() {
                    let callbacks = listeners.lock().map(|c| c.clone()).unwrap_or_default();
                    for callback in callbacks {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            callback(event.clone())
                        }));
                    }
                }
            })
            .map_err(|e| BackendError::Os(format!("Could not start audio notifications: {e}")))?;
        let errors = Errors::default();
        let worker_errors = errors.clone();
        let invalidation = Invalidation {
            dirty: Arc::new(AtomicU8::new(0)),
            wake: tx.clone(),
            events,
        };
        let worker = thread::Builder::new()
            .name("wasapi-control".into())
            .spawn(move || {
                let result = (|| {
                    let _com = Com::enter()?;
                    let mut mixer = Mixer::new(invalidation, worker_errors, recover_enabled)?;
                    let _ = ready.send(Ok(()));
                    loop {
                        let command = rx.recv_timeout(mixer.wait_time());
                        if matches!(
                            command,
                            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected)
                        ) {
                            break;
                        }
                        mixer.refresh();
                        match command {
                            Ok(Command::Run(job)) => job(&mut mixer),
                            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Ok(Command::Changed) | Err(mpsc::RecvTimeoutError::Timeout) => (),
                        }
                    }
                    Ok::<_, BackendError>(())
                })();
                if let Err(e) = result {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| BackendError::Os(format!("Could not start Windows audio: {e}")))?;
        match started.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                worker: Mutex::new(Some(worker)),
                callbacks,
                errors,
                next_lease: AtomicU64::new(1),
            }),
            other => {
                let _ = worker.join();
                Err(other.ok().and_then(Result::err).unwrap_or_else(|| {
                    BackendError::Os("Windows audio stopped while starting.".into())
                }))
            }
        }
    }
    fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Mixer) -> Result<T, BackendError> + Send + 'static,
    ) -> Result<T, BackendError> {
        let (reply, receive) = mpsc::sync_channel(1);
        self.tx
            .send(Command::Run(Box::new(move |m| {
                let _ = reply.send(action(m));
            })))
            .map_err(|_| BackendError::Os("Windows audio is stopped.".into()))?;
        receive
            .recv()
            .map_err(|_| BackendError::Os("Windows audio stopped before replying.".into()))?
    }
    /// Failures after stream startup, including device loss and mixer restoration.
    pub fn take_errors(&self) -> Vec<BackendError> {
        self.errors
            .lock()
            .map(|mut e| std::mem::take(&mut *e))
            .unwrap_or_default()
    }
    #[cfg(feature = "test-support")]
    pub fn test_app_levels(&self, app: &AppId) -> Result<Vec<(bool, f32)>, BackendError> {
        let app = app.clone();
        self.call(move |_| {
            sessions()?
                .into_iter()
                .filter(|s| s.app == app)
                .map(|s| {
                    Ok((
                        unsafe { s.volume.GetMute() }
                            .map_err(|e| error("read test app mute", e))?
                            .as_bool(),
                        unsafe { s.volume.GetMasterVolume() }
                            .map_err(|e| error("read test app volume", e))?,
                    ))
                })
                .collect()
        })
    }
    /// Restore abandoned settings before starting routes. `new` also runs this;
    /// missing processes/sessions remain journaled and are retried while running.
    pub fn recover(&self) -> Result<usize, BackendError> {
        self.call(|m| m.recover())
    }
    #[cfg(feature = "test-support")]
    pub fn test_default_output(&self) -> Result<stream::Output, BackendError> {
        self.output_stream(
            &self.test_default_id()?,
            Format::DEFAULT,
            Audibility::DigitalSilence,
        )
    }
    #[cfg(feature = "test-support")]
    pub fn test_default_id(&self) -> Result<OutputId, BackendError> {
        self.call(|_| {
            let d = unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole) }
                .map_err(|e| error("resolve the helper default output", e))?;
            device_id(&d).map(OutputId)
        })
    }
    #[cfg(feature = "test-support")]
    pub fn test_route_pid(&self, pid: u32, output: &OutputId) -> Result<(), BackendError> {
        let output = output.clone();
        self.call(move |m| {
            let app = exe(pid).ok_or_else(|| BackendError::Os("Helper stopped.".into()))?;
            m.leases.insert(u64::MAX, CaptureTarget::App(app));
            m.route_pid(pid, &output.0)
        })
    }
    #[cfg(feature = "test-support")]
    pub fn test_policy_iid(&self) -> Result<String, BackendError> {
        self.call(|_| Policy::activate().map(|(_, iid)| format!("{iid:?}")))
    }
    #[cfg(feature = "test-support")]
    pub fn test_policy(&self, pid: u32) -> Result<Vec<String>, BackendError> {
        self.call(move |_| {
            let policy = Policy::new()?;
            (0..3).map(|r| policy.get(pid, r)).collect()
        })
    }
    #[cfg(feature = "test-support")]
    pub fn test_restore_routes(&self) -> Result<(), BackendError> {
        self.call(|m| {
            m.leases.remove(&u64::MAX);
            m.restore_routes(&[]);
            Ok(())
        })
    }
    #[cfg(feature = "test-support")]
    pub fn test_sessions(&self, pid: u32) -> Result<Vec<(String, bool)>, BackendError> {
        self.call(move |_| {
            Ok(sessions()?
                .into_iter()
                .filter(|s| s.pid == pid)
                .map(|s| {
                    (
                        s.endpoint,
                        unsafe { s.control.GetState() }.ok() == Some(AudioSessionStateActive),
                    )
                })
                .collect())
        })
    }
    pub fn capture_stream(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
    ) -> Result<stream::Capture, BackendError> {
        self.capture_stream_with_mode(target, options, false)
    }
    pub fn capture_stream_with_mode(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
        low_latency: bool,
    ) -> Result<stream::Capture, BackendError> {
        if matches!(target, CaptureTarget::EverythingExcept(ex) if !ex.is_empty()) {
            return Err(BackendError::Os(
                "Windows cannot safely exclude additional apps yet. Route individual apps instead."
                    .into(),
            ));
        }
        let mut capture = stream::Capture::start(
            target.clone(),
            options.exclude.clone(),
            self.errors.clone(),
            low_latency,
        )?;
        if options.mute_locally && matches!(target, CaptureTarget::App(_)) {
            let lease = self.next_lease.fetch_add(1, Relaxed);
            let target = match target {
                CaptureTarget::App(app) => CaptureTarget::App(normalize_app(&app.0)),
                _ => target.clone(),
            };
            self.call(move |m| {
                if virtual_output(&m.outputs).is_none() {
                    let label=match &target {CaptureTarget::App(app)=>app_label(app),_=>"This app".into()};
                    report(&m.errors, BackendError::Notice(format!("No virtual output is available. {label} is still also playing on this PC.")));
                    return Ok(());
                }
                m.leases.insert(lease, target);
                if let Err(e) = m.apply() {
                    m.leases.remove(&lease);
                    if let Err(restore) = m.apply() {
                        report(&m.errors, restore);
                    }
                    return Err(e);
                }
                Ok(())
            })?;
            let tx = self.tx.clone();
            capture.set_release(Box::new(move || {
                release_lease(&tx, lease);
            }));
        }
        if options.mute_locally && matches!(target, CaptureTarget::EverythingExcept(_)) {
            report(&self.errors, BackendError::Notice("Windows can capture everything except this router, but these apps are still also playing on this PC. Route individual apps to silence them here.".into()));
        }
        Ok(capture)
    }
    pub fn output_stream(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<stream::Output, BackendError> {
        stream::Output::start(output.clone(), format, audibility, self.errors.clone())
    }
    pub fn low_latency_output_stream(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<stream::Output, BackendError> {
        stream::Output::start_low_latency(output.clone(), format, audibility, self.errors.clone())
    }
    /// Opens only the explicitly named virtual endpoint, without starting it.
    #[cfg(feature = "test-support")]
    pub fn test_loopback_timing(
        &self,
        output: &OutputId,
    ) -> Result<(u32, u32, Option<u32>), BackendError> {
        let output = output.clone();
        self.call(move |_| {
            if !outputs()?.iter().any(|o| {
                o.id == output
                    && o.display_name
                        .to_lowercase()
                        .contains("steam streaming speakers")
            }) {
                return Err(BackendError::Os(
                    "Loopback timing requires Steam Streaming Speakers.".into(),
                ));
            }
            let device = get_device(&output)?;
            let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|e| error("open virtual loopback", e))?;
            let mix =
                unsafe { client.GetMixFormat() }.map_err(|e| error("read virtual format", e))?;
            let rate = unsafe { (*mix).nSamplesPerSec };
            let result = unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    0,
                    0,
                    mix,
                    None,
                )
            };
            unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(mix.cast())) };
            result.map_err(|e| error("initialize virtual loopback", e))?;
            let mut period = 0;
            unsafe { client.GetDevicePeriod(Some(&mut period), None) }
                .map_err(|e| error("read loopback period", e))?;
            let buffer =
                unsafe { client.GetBufferSize() }.map_err(|e| error("read loopback buffer", e))?;
            let latency = unsafe { client.GetStreamLatency() }
                .ok()
                .map(|ns| (ns.max(0) as u64 * rate as u64 / 10_000_000) as u32);
            Ok((
                buffer,
                (period.max(0) as u64 * rate as u64 / 10_000_000) as u32,
                latency,
            ))
        })
    }
}
impl Drop for WindowsBackend {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if let Ok(worker) = self.worker.get_mut() {
            if let Some(t) = worker.take() {
                let _ = t.join();
            }
        }
    }
}
impl Backend for WindowsBackend {
    fn output_processes(&self, excluding: &[AppId]) -> Result<Vec<OutputProcess>, BackendError> {
        let excluding = excluding.to_vec();
        self.call(move |m| {
            let tree = process_tree();
            let roots: Vec<_> = tree
                .keys()
                .copied()
                .filter(|&pid| exe(pid).is_some_and(|app| excluding.contains(&app)))
                .collect();
            Ok(m.sessions
                .iter()
                .filter(|s| {
                    unsafe { s.control.GetState() }.ok() == Some(AudioSessionStateActive)
                        && !roots.iter().any(|&root| {
                            descendant(s.pid, root, &tree) || descendant(root, s.pid, &tree)
                        })
                })
                .map(|s| OutputProcess {
                    pid: s.pid,
                    app: s.app.clone(),
                    display_name: display_name(s.pid, &s.app),
                })
                .collect())
        })
    }
    fn observe_process(&self, pid: u32) -> Result<Box<dyn CaptureStream>, BackendError> {
        // A separate error queue keeps a diagnostic tap failure from falling
        // back an unrelated routed app. This path never acquires a mixer lease.
        stream::Capture::observe(pid).map(|s| Box::new(s) as _)
    }
    fn app_output(&self, app: &AppId) -> Result<Option<AppOutput>, BackendError> {
        let app = normalize_app(&app.0);
        self.call(move |m| {
            let Some(session) = m.sessions.iter().find(|s| s.app == app) else {
                return Ok(None);
            };
            let follows_default = Policy::new()
                .and_then(|p| p.get(session.pid, 0))
                .ok()
                .is_some_and(|output| output.is_empty());
            Ok(Some(AppOutput {
                output: OutputId(session.endpoint.clone()),
                follows_default,
            }))
        })
    }
    fn take_errors(&self) -> Vec<BackendError> {
        WindowsBackend::take_errors(self)
    }
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        self.call(|m| {
            m.sample_app_meters();
            let mut apps = m.apps.clone();
            for app in &mut apps {
                app.is_playing = m.playing.contains(&app.id);
            }
            Ok(apps)
        })
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        self.call(|m| Ok(m.outputs.clone()))
    }
    fn list_inputs(&self) -> Result<Vec<InputInfo>, BackendError> {
        self.call(|_| inputs())
    }
    fn capture_input(
        &self,
        input: &InputId,
        low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        let capture = stream::Capture::input(input.clone(), low_latency)?;
        let timing = capture.diagnostics();
        let frames = timing
            .stream_latency_frames
            .unwrap_or_default()
            .max(timing.device_period_frames);
        let ms = (frames > 0).then(|| frames as f64 * 1000. / capture.format().sample_rate as f64);
        Ok((Box::new(capture), ms))
    }
    fn capture_permission(&self) -> Permission {
        Permission::NotNeeded
    }
    fn capture(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        self.capture_stream(target, options)
            .map(|s| Box::new(s) as _)
    }
    fn open_output(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        self.output_stream(output, format, audibility)
            .map(|s| Box::new(s) as _)
    }
    fn set_app_muted(&self, app: &AppId, muted: bool) -> Result<(), BackendError> {
        let app = normalize_app(&app.0);
        self.call(move |m| {
            m.require_app(&app)?;
            m.desired.entry(app).or_default().mute = Some(muted);
            m.apply()
        })
    }
    fn set_app_volume(&self, app: &AppId, volume: f32) -> Result<(), BackendError> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(BackendError::Os(
                "App volume must be between 0 and 1.".into(),
            ));
        }
        let app = normalize_app(&app.0);
        self.call(move |m| {
            m.require_app(&app)?;
            m.desired.entry(app).or_default().volume = Some(volume);
            m.apply()
        })
    }
    fn subscribe(&self, callback: Box<dyn Fn(BackendEvent) + Send + Sync>) {
        if let Ok(mut c) = self.callbacks.lock() {
            c.push(Arc::from(callback));
        }
    }
}
fn meter_peaks(meter: &IAudioMeterInformation) -> Option<([f32; 2], bool)> {
    let count = unsafe { meter.GetMeteringChannelCount() }.ok()? as usize;
    if count == 0 || count > 64 {
        return None;
    }
    let mut values = vec![0.; count];
    unsafe { meter.GetChannelsPeakValues(&mut values) }.ok()?;
    Some((
        [values[0], values[1.min(count - 1)]],
        values.iter().any(|v| *v > 0.),
    ))
}
#[derive(Default)]
struct Desired {
    mute: Option<bool>,
    volume: Option<f32>,
}
struct Saved {
    app: AppId,
    volume: ISimpleAudioVolume,
    mute: bool,
    level: f32,
    changed_mute: bool,
    changed_volume: bool,
    errors: Errors,
    mute_record: Option<std::path::PathBuf>,
    volume_record: Option<std::path::PathBuf>,
}
impl Drop for Saved {
    fn drop(&mut self) {
        if self.changed_mute {
            let restored = (|| {
                let current = unsafe { self.volume.GetMute() }
                    .map_err(|e| error("read the persisted app mute", e))?
                    .as_bool();
                journal::restore_value(self.mute, current, |value| {
                    unsafe { self.volume.SetMute(value, std::ptr::null()) }
                        .map_err(|e| error("restore the app mute", e))
                })
            })();
            if let Err(e) = restored {
                report(&self.errors, app_error(&self.app, e));
            } else if let Some(path) = &self.mute_record {
                if let Err(e) = journal::complete(path) {
                    report(&self.errors, app_error(&self.app, e));
                }
            }
        }
        if self.changed_volume {
            let restored = (|| {
                let current = unsafe { self.volume.GetMasterVolume() }
                    .map_err(|e| error("read the persisted app volume", e))?;
                journal::restore_value(self.level, current, |value| {
                    unsafe { self.volume.SetMasterVolume(value, std::ptr::null()) }
                        .map_err(|e| error("restore the app volume", e))
                })
            })();
            if let Err(e) = restored {
                report(&self.errors, app_error(&self.app, e));
            } else if let Some(path) = &self.volume_record {
                if let Err(e) = journal::complete(path) {
                    report(&self.errors, app_error(&self.app, e));
                }
            }
        }
    }
}
struct SessionWatch {
    control: IAudioSessionControl2,
    callback: IAudioSessionEvents,
}
impl Drop for SessionWatch {
    fn drop(&mut self) {
        let _ = unsafe {
            self.control
                .UnregisterAudioSessionNotification(&self.callback)
        };
    }
}
struct ManagerWatch {
    manager: IAudioSessionManager2,
    callback: IAudioSessionNotification,
}
impl Drop for ManagerWatch {
    fn drop(&mut self) {
        let _ = unsafe { self.manager.UnregisterSessionNotification(&self.callback) };
    }
}
struct Routed {
    app: AppId,
    pid: u32,
    role: i32,
    original: String,
    record: std::path::PathBuf,
    retry_after: Option<Instant>,
    pending_reported: bool,
}
struct Mixer {
    sessions: Vec<Session>,
    apps: Vec<AppInfo>,
    outputs: Vec<OutputInfo>,
    app_meters: Vec<(AppId, IAudioSessionControl2, IAudioMeterInformation)>,
    output_meters: BTreeMap<OutputId, IAudioMeterInformation>,
    peaks: MeterSnapshot,
    playing: std::collections::BTreeSet<AppId>,
    app_meter_time: Option<Instant>,
    output_meter_time: Option<Instant>,
    last_safety: Instant,
    last_policy: Instant,
    journal: Journal,
    recover_enabled: bool,
    last_recovery: Instant,
    recovery_error: Option<BackendError>,
    routed: BTreeMap<(AppId, i32), Routed>,
    routed_pids: std::collections::BTreeSet<(u32, AppId)>,
    warned: std::collections::BTreeSet<AppId>,
    desired: BTreeMap<AppId, Desired>,
    leases: BTreeMap<u64, CaptureTarget>,
    saved: BTreeMap<String, Saved>,
    watchers: BTreeMap<String, SessionWatch>,
    managers: BTreeMap<String, ManagerWatch>,
    enumerator: IMMDeviceEnumerator,
    notification: IMMNotificationClient,
    invalidation: Invalidation,
    errors: Errors,
}
impl Mixer {
    fn new(
        invalidation: Invalidation,
        errors: Errors,
        recover_enabled: bool,
    ) -> Result<Self, BackendError> {
        let journal = Journal::new()?;
        if recover_enabled {
            journal.recover()?;
            for notice in journal.take_notices() {
                report(&errors, notice);
            }
        }
        let enumerator = enumerator()?;
        let notification: IMMNotificationClient = DeviceNotify(invalidation.clone()).into();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&notification) }
            .map_err(|e| error("watch audio devices", e))?;
        let mut m = Self {
            sessions: Vec::new(),
            apps: Vec::new(),
            outputs: Vec::new(),
            app_meters: Vec::new(),
            output_meters: BTreeMap::new(),
            peaks: Default::default(),
            playing: Default::default(),
            app_meter_time: None,
            output_meter_time: None,
            last_safety: Instant::now(),
            last_policy: Instant::now(),
            journal,
            recover_enabled,
            last_recovery: Instant::now(),
            recovery_error: None,
            routed: BTreeMap::new(),
            routed_pids: Default::default(),
            warned: Default::default(),
            desired: BTreeMap::new(),
            leases: BTreeMap::new(),
            saved: BTreeMap::new(),
            watchers: BTreeMap::new(),
            managers: BTreeMap::new(),
            enumerator,
            notification,
            invalidation,
            errors,
        };
        m.refresh_inventory(SESSION_DIRTY | OUTPUT_DIRTY)?;
        Ok(m)
    }
    fn route_pid(&mut self, pid: u32, output: &str) -> Result<(), BackendError> {
        let app = exe(pid).ok_or_else(|| {
            BackendError::Os("The app stopped before its output could be changed.".into())
        })?;
        if pid == std::process::id() {
            return Err(BackendError::Os(
                "The router cannot redirect itself.".into(),
            ));
        }
        let policy = Policy::new()?;
        for role in 0..3 {
            let key = (app.clone(), role);
            if !self.routed.contains_key(&key) {
                let original = policy.get(pid, role).map_err(|e| {
                    BackendError::Os(format!("{e} (app {}, process {pid}, role {role})", app.0))
                })?;
                let original = original_output(original, output);
                let record = self.journal.save(&Undo::Endpoint {
                    app: app.0.clone(),
                    pid,
                    role,
                    original: original.clone(),
                })?;
                self.routed.insert(
                    key,
                    Routed {
                        app: app.clone(),
                        pid,
                        role,
                        original,
                        record,
                        retry_after: None,
                        pending_reported: false,
                    },
                );
            }
            policy.set(pid, role, &policy::pack(output))?;
        }
        self.routed_pids.insert((pid, app));
        Ok(())
    }
    fn restore_routes(&mut self, keep: &[AppId]) {
        self.routed_pids.retain(|(_, app)| keep.contains(app));
        self.warned.retain(|app| keep.contains(app));
        let keys: Vec<_> = self
            .routed
            .keys()
            .filter(|(app, _)| !keep.contains(app))
            .cloned()
            .collect();
        for key in keys {
            let route = &self.routed[&key];
            if route.retry_after.is_some_and(|at| Instant::now() < at) {
                continue;
            }
            let restore = (|| {
                let policy = Policy::new()?;
                let mut pids: Vec<_> = process_tree()
                    .keys()
                    .copied()
                    .filter(|p| exe(*p).as_ref() == Some(&route.app))
                    .collect();
                if exe(route.pid).as_ref() == Some(&route.app) && !pids.contains(&route.pid) {
                    pids.push(route.pid);
                }
                if pids.is_empty() {
                    return Ok(false);
                }
                for pid in pids {
                    if policy.get(pid, route.role)? != route.original {
                        policy.set(pid, route.role, &route.original)?;
                    }
                }
                journal::complete(&route.record)?;
                Ok::<_, BackendError>(true)
            })();
            match restore {
                Ok(true) => {
                    self.routed.remove(&key);
                }
                other => {
                    let route = self.routed.get_mut(&key).unwrap();
                    route.retry_after = Some(Instant::now() + Duration::from_secs(30));
                    if !route.pending_reported {
                        report(&self.errors, BackendError::Notice(match other {
                            Err(e) => format!("{}'s earlier audio settings are still waiting to be restored: {e}", app_label(&route.app)),
                            _ => format!("{}'s earlier audio settings are waiting for it to run again.", app_label(&route.app)),
                        }));
                        route.pending_reported = true;
                    }
                }
            }
        }
    }
    fn apply_routes(&mut self) -> Result<(), BackendError> {
        if self.leases.is_empty() {
            self.restore_routes(&[]);
            return Ok(());
        }
        let tree = process_tree();
        let targets: Vec<_> = self
            .leases
            .values()
            .filter_map(|t| {
                if let CaptureTarget::App(a) = t {
                    Some(a.clone())
                } else {
                    None
                }
            })
            .collect();
        let roots: Vec<_> = tree
            .keys()
            .copied()
            .filter(|p| exe(*p).is_some_and(|a| targets.contains(&a)))
            .collect();
        let audio_pids: Vec<_> = self.sessions.iter().map(|s| s.pid).collect();
        let pids: Vec<_> = tree
            .keys()
            .copied()
            .filter(|p| {
                *p != std::process::id()
                    && (roots.contains(p) || audio_pids.contains(p))
                    && roots.iter().any(|r| descendant(*p, *r, &tree))
            })
            .collect();
        let keep: Vec<_> = pids.iter().filter_map(|p| exe(*p)).collect();
        self.routed_pids
            .retain(|(pid, app)| pids.contains(pid) && exe(*pid).as_ref() == Some(app));
        self.restore_routes(&keep);
        if pids.is_empty() {
            return Ok(());
        }
        let Some(output) = virtual_output(&self.outputs).cloned() else {
            for app in &targets {
                report(&self.errors, BackendError::App(app.clone(), "The virtual output disappeared. This app may still also be playing on this PC.".into()));
            }
            return Ok(());
        };
        for pid in pids {
            // Avoid a repeated policy write/broadcast on every discovery tick.
            let app = exe(pid).ok_or_else(|| BackendError::Os("The routed app stopped.".into()))?;
            if !self.routed_pids.contains(&(pid, app.clone())) {
                if let Err(e) = self.route_pid(pid, &output.id.0) {
                    let root = targets
                        .iter()
                        .find(|app| {
                            roots.iter().any(|root| {
                                exe(*root).as_ref() == Some(app) && descendant(pid, *root, &tree)
                            })
                        })
                        .unwrap_or(&app);
                    report(&self.errors, app_error(root, e));
                }
            }
            if self.sessions.iter().any(|s| {
                s.pid == pid
                    && s.endpoint != output.id.0
                    && unsafe { s.control.GetState() }.ok() == Some(AudioSessionStateActive)
            }) && self.warned.insert(app.clone())
            {
                report(&self.errors, BackendError::Notice(format!("{} will move when it next restarts its audio. Until then it also plays on this PC.",app_label(&app))));
            }
        }
        Ok(())
    }
    fn require_app(&self, app: &AppId) -> Result<(), BackendError> {
        if self.sessions.iter().any(|s| &s.app == app) {
            Ok(())
        } else {
            Err(BackendError::AppNotFound(app.clone()))
        }
    }
    fn recover(&self) -> Result<usize, BackendError> {
        let result = self.journal.recover();
        for notice in self.journal.take_notices() {
            report(&self.errors, notice);
        }
        result
    }
    fn refresh(&mut self) {
        let mut dirty = self.invalidation.dirty.swap(0, AcqRel);
        if dirty & OUTPUT_DIRTY != 0 {
            // A remove/replug burst may end with identical endpoint metadata.
            // Reacquire interfaces because the old endpoint object can be invalid.
            self.output_meters.clear();
        }
        if self.last_safety.elapsed() >= SAFETY_POLL {
            dirty |= SESSION_DIRTY | OUTPUT_DIRTY;
            self.last_safety = Instant::now();
        }
        if dirty != 0 {
            // Retain the previous snapshot on failure; retry at the safety poll.
            if let Err(e) = self.refresh_inventory(dirty) {
                report(&self.errors, e);
            }
        }
        if self.recover_enabled && self.last_recovery.elapsed() >= Duration::from_secs(30) {
            self.last_recovery = Instant::now();
            let failure = self.recover().err();
            if failure != self.recovery_error {
                if let Some(e) = &failure {
                    report(&self.errors, e.clone());
                }
                self.recovery_error = failure;
            }
        }
        if (dirty != 0 || self.last_policy.elapsed() >= POLICY_TICK) && self.has_policy() {
            if let Err(e) = self.apply() {
                report(&self.errors, e);
            }
        }
    }
    fn has_policy(&self) -> bool {
        !self.desired.is_empty() || !self.leases.is_empty() || !self.routed.is_empty()
    }
    fn wait_time(&self) -> Duration {
        let inventory = SAFETY_POLL.saturating_sub(self.last_safety.elapsed());
        if self.has_policy() {
            inventory.min(POLICY_TICK.saturating_sub(self.last_policy.elapsed()))
        } else {
            inventory
        }
    }
    fn refresh_inventory(&mut self, dirty: u8) -> Result<(), BackendError> {
        if dirty & OUTPUT_DIRTY != 0 {
            let outputs = outputs()?;
            self.output_meters
                .retain(|id, _| outputs.iter().any(|o| &o.id == id));
            for output in &outputs {
                if !self.output_meters.contains_key(&output.id) {
                    if let Some(meter) = get_device(&output.id).ok().and_then(|d| unsafe {
                        d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
                    }) {
                        self.output_meters.insert(output.id.clone(), meter);
                    }
                }
            }
            if outputs != self.outputs {
                let _ = self.invalidation.events.send(BackendEvent::OutputsChanged);
            }
            self.outputs = outputs;
        }
        // Endpoints must be watched before enumerating their initial sessions.
        if dirty & OUTPUT_DIRTY != 0 {
            self.refresh_managers();
        }
        if dirty & (SESSION_DIRTY | OUTPUT_DIRTY) != 0 {
            let mut sessions = sessions()?;
            sessions
                .retain(|s| unsafe { s.control.GetState() }.ok() != Some(AudioSessionStateExpired));
            let apps = apps(&sessions);
            self.app_meters = sessions
                .iter()
                .filter_map(|s| {
                    s.control
                        .cast()
                        .ok()
                        .map(|meter| (s.app.clone(), s.control.clone(), meter))
                })
                .collect();
            let live: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
            for s in &sessions {
                if !self.watchers.contains_key(&s.id) {
                    let callback: IAudioSessionEvents =
                        SessionNotify(self.invalidation.clone()).into();
                    if unsafe { s.control.RegisterAudioSessionNotification(&callback) }.is_ok() {
                        self.watchers.insert(
                            s.id.clone(),
                            SessionWatch {
                                control: s.control.clone(),
                                callback,
                            },
                        );
                    }
                }
            }
            self.watchers.retain(|id, _| live.contains(id));
            self.saved.retain(|id, _| live.contains(id));
            if apps != self.apps {
                let _ = self.invalidation.events.send(BackendEvent::AppsChanged);
            }
            self.sessions = sessions;
            self.apps = apps;
        }
        Ok(())
    }
    fn sample_app_meters(&mut self) {
        if self
            .app_meter_time
            .is_some_and(|time| time.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.app_meter_time = Some(Instant::now());
        self.peaks.0.clear();
        self.playing.clear();
        for (id, control, meter) in &self.app_meters {
            if unsafe { control.GetState() }.ok() != Some(AudioSessionStateActive) {
                continue;
            }
            if let Some((values, playing)) = meter_peaks(meter) {
                if playing {
                    self.playing.insert(id.clone());
                }
                let peak = self.peaks.0.entry(id.clone()).or_default();
                for c in 0..2 {
                    peak[c] = peak[c].max(values[c]);
                }
            }
        }
    }
    fn sample_meters(&mut self) {
        self.sample_app_meters();
        if self
            .output_meter_time
            .is_some_and(|time| time.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.output_meter_time = Some(Instant::now());
        self.peaks.1 = self
            .output_meters
            .iter()
            .filter_map(|(id, meter)| meter_peaks(meter).map(|(peak, _)| (id.clone(), peak)))
            .collect();
    }
    fn refresh_managers(&mut self) {
        // Discover newly active endpoints. Manager/session registrations are scoped.
        if let Ok(list) = unsafe {
            self.enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
        } {
            let mut live = Vec::new();
            for i in 0..unsafe { list.GetCount() }.unwrap_or(0) {
                let Ok(device) = (unsafe { list.Item(i) }) else {
                    continue;
                };
                let Ok(id) = device_id(&device) else { continue };
                live.push(id.clone());
                if self.managers.contains_key(&id) {
                    continue;
                }
                let Ok(manager): windows::core::Result<IAudioSessionManager2> =
                    (unsafe { device.Activate(CLSCTX_ALL, None) })
                else {
                    continue;
                };
                let callback: IAudioSessionNotification =
                    SessionNotify(self.invalidation.clone()).into();
                if unsafe { manager.RegisterSessionNotification(&callback) }.is_ok() {
                    // GetCount primes notifications, per the WASAPI contract.
                    let _ = unsafe { manager.GetSessionEnumerator().and_then(|l| l.GetCount()) };
                    self.managers.insert(id, ManagerWatch { manager, callback });
                }
            }
            self.managers.retain(|id, _| live.contains(id));
        }
    }
    fn apply(&mut self) -> Result<(), BackendError> {
        self.last_policy = Instant::now();
        self.apply_routes()?;
        for s in &self.sessions {
            let desired = self.desired.get(&s.app);
            let mute = desired.and_then(|d| d.mute);
            let volume = desired.and_then(|d| d.volume);
            if mute.is_none() && volume.is_none() && !self.saved.contains_key(&s.id) {
                continue;
            }
            (|| -> Result<(), BackendError> {
                if !self.saved.contains_key(&s.id) {
                    self.saved.insert(
                        s.id.clone(),
                        Saved {
                            app: s.app.clone(),
                            mute: unsafe { s.volume.GetMute() }
                                .map_err(|e| error("remember the app mute", e))?
                                .as_bool(),
                            level: unsafe { s.volume.GetMasterVolume() }
                                .map_err(|e| error("remember the app volume", e))?,
                            volume: s.volume.clone(),
                            changed_mute: false,
                            changed_volume: false,
                            errors: self.errors.clone(),
                            mute_record: None,
                            volume_record: None,
                        },
                    );
                }
                let saved = self.saved.get_mut(&s.id).unwrap();
                if let Some(mute) = mute {
                    if saved.mute_record.is_none() {
                        saved.mute_record = Some(self.journal.save(&Undo::Mute {
                            app: s.app.0.clone(),
                            session: s.key.clone(),
                            endpoint: s.endpoint.clone(),
                            original: saved.mute,
                        })?);
                    }
                    // Mark before the OS call: an error may still have changed persisted state.
                    saved.changed_mute = true;
                    if unsafe { saved.volume.GetMute() }.map(|v| v.as_bool()).ok() != Some(mute) {
                        unsafe { saved.volume.SetMute(mute, std::ptr::null()) }
                            .map_err(|e| error("change the app mute", e))?;
                    }
                    saved.changed_mute = true;
                } else if saved.changed_mute {
                    unsafe { saved.volume.SetMute(saved.mute, std::ptr::null()) }
                        .map_err(|e| error("restore the app mute", e))?;
                    saved.changed_mute = false;
                }
                if let Some(level) = volume {
                    if saved.volume_record.is_none() {
                        saved.volume_record = Some(self.journal.save(&Undo::Volume {
                            app: s.app.0.clone(),
                            session: s.key.clone(),
                            endpoint: s.endpoint.clone(),
                            original: saved.level,
                        })?);
                    }
                    saved.changed_volume = true;
                    if unsafe { saved.volume.GetMasterVolume() }.ok() != Some(level) {
                        unsafe { saved.volume.SetMasterVolume(level, std::ptr::null()) }
                            .map_err(|e| error("change the app volume", e))?;
                    }
                    saved.changed_volume = true;
                }
                Ok(())
            })()
            .map_err(|e| app_error(&s.app, e))?;
        }
        Ok(())
    }
}
impl Drop for Mixer {
    fn drop(&mut self) {
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.notification)
        };
        self.watchers.clear();
        self.managers.clear();
        self.saved.clear();
        self.restore_routes(&[]);
    }
}

#[implement(IMMNotificationClient)]
struct DeviceNotify(Invalidation);
impl IMMNotificationClient_Impl for DeviceNotify_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        self.0
            .changed(OUTPUT_DIRTY | SESSION_DIRTY, BackendEvent::OutputsChanged);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.0
            .changed(OUTPUT_DIRTY | SESSION_DIRTY, BackendEvent::OutputsChanged);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.0
            .changed(OUTPUT_DIRTY | SESSION_DIRTY, BackendEvent::OutputsChanged);
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender {
            self.0
                .changed(OUTPUT_DIRTY, BackendEvent::DefaultOutputChanged);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        self.0
            .changed(OUTPUT_DIRTY | SESSION_DIRTY, BackendEvent::OutputsChanged);
        Ok(())
    }
}
#[implement(IAudioSessionNotification, IAudioSessionEvents)]
struct SessionNotify(Invalidation);
impl SessionNotify_Impl {
    fn changed(&self) -> windows::core::Result<()> {
        self.0.changed(0, BackendEvent::AppsChanged);
        Ok(())
    }
}
impl IAudioSessionNotification_Impl for SessionNotify_Impl {
    fn OnSessionCreated(&self, _: Ref<'_, IAudioSessionControl>) -> windows::core::Result<()> {
        self.0.changed(SESSION_DIRTY, BackendEvent::AppsChanged);
        Ok(())
    }
}
impl IAudioSessionEvents_Impl for SessionNotify_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        self.changed()
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        self.changed()
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> windows::core::Result<()> {
        self.changed()
    }
    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        _: *const GUID,
    ) -> windows::core::Result<()> {
        self.changed()
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> windows::core::Result<()> {
        self.changed()
    }
    fn OnStateChanged(&self, state: AudioSessionState) -> windows::core::Result<()> {
        if state == AudioSessionStateExpired {
            self.0.changed(SESSION_DIRTY, BackendEvent::AppsChanged);
            Ok(())
        } else {
            self.changed()
        }
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        self.0.changed(SESSION_DIRTY, BackendEvent::AppsChanged);
        Ok(())
    }
}

// A late-starting app can still have our override after an unclean exit.
// Restoring that value would strand it on the virtual output again (F3).
fn original_output(current: String, output: &str) -> String {
    if current.eq_ignore_ascii_case(&policy::pack(output)) {
        String::new()
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_virtual_override_restores_the_default_in_every_role() {
        let output = "virtual-endpoint";
        for role in 0..3 {
            let original = original_output(policy::pack(output).to_uppercase(), output);
            let record = Undo::Endpoint {
                app: "late-starting-app.exe".into(),
                pid: 123,
                role,
                original,
            };
            let saved = serde_json::to_vec(&record).unwrap();
            let Undo::Endpoint { original, .. } = serde_json::from_slice(&saved).unwrap() else {
                panic!("expected endpoint undo record");
            };
            assert!(original.is_empty());
            let mut restored = None;
            journal::restore_value(original, policy::pack(output), |value| {
                restored = Some(value);
                Ok(())
            })
            .unwrap();
            assert_eq!(restored.as_deref(), Some(""));
        }
    }
    #[test]
    fn original_output_keeps_default_and_other_endpoint_preferences() {
        for current in [
            String::new(),
            policy::pack("physical"),
            policy::pack("other-virtual"),
        ] {
            assert_eq!(original_output(current.clone(), "our-virtual"), current);
        }
    }
    #[test]
    fn native_notifications_invalidate_coalesce_and_deliver_events() {
        let (wake, commands) = mpsc::channel();
        let (events, incoming) = mpsc::channel();
        let invalidation = Invalidation {
            dirty: Arc::new(AtomicU8::new(0)),
            wake,
            events,
        };
        let endpoint: IMMNotificationClient = DeviceNotify(invalidation.clone()).into();
        let session: IAudioSessionNotification = SessionNotify(invalidation.clone()).into();
        let state: IAudioSessionEvents = session.cast().unwrap();
        unsafe {
            session
                .OnSessionCreated(None::<&IAudioSessionControl>)
                .unwrap();
            state.OnStateChanged(AudioSessionStateExpired).unwrap();
            state
                .OnSessionDisconnected(DisconnectReasonDeviceRemoval)
                .unwrap();
            endpoint.OnDeviceAdded(PCWSTR::null()).unwrap();
            endpoint.OnDeviceRemoved(PCWSTR::null()).unwrap();
            endpoint
                .OnDeviceStateChanged(PCWSTR::null(), DEVICE_STATE_DISABLED)
                .unwrap();
            endpoint
                .OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null())
                .unwrap();
        }
        assert_eq!(
            invalidation.dirty.swap(0, AcqRel),
            SESSION_DIRTY | OUTPUT_DIRTY
        );
        assert!(matches!(commands.try_recv(), Ok(Command::Changed)));
        assert!(commands.try_recv().is_err(), "bursts need only one wakeup");
        let events: Vec<_> = incoming.try_iter().collect();
        assert_eq!(events.len(), 7);
        assert!(events[..3]
            .iter()
            .all(|e| matches!(e, BackendEvent::AppsChanged)));
        assert!(events[3..6]
            .iter()
            .all(|e| matches!(e, BackendEvent::OutputsChanged)));
        assert!(matches!(events[6], BackendEvent::DefaultOutputChanged));
        unsafe {
            session
                .OnSessionCreated(None::<&IAudioSessionControl>)
                .unwrap();
        }
        assert!(
            matches!(commands.try_recv(), Ok(Command::Changed)),
            "an event during refresh must wake again"
        );
    }
    #[test]
    fn stalled_control_keeps_release_queued_without_blocking_drop() {
        let (tx, rx) = mpsc::channel();
        let before = Instant::now();
        release_lease(&tx, 1);
        assert!(before.elapsed() < Duration::from_millis(250));
        assert!(matches!(rx.try_recv(), Ok(Command::Run(_))));
    }
    #[test]
    fn virtual_selection_never_uses_physical_and_prefers_steam_speakers() {
        let out = |name: &str, is_virtual: bool| OutputInfo {
            id: OutputId(name.into()),
            display_name: name.into(),
            is_default: !is_virtual,
            is_virtual,
            sample_rate: 48_000,
            channels: 2,
        };
        assert!(virtual_output(&[out("Physical speakers", false)]).is_none());
        let outputs = [
            out("Physical speakers", false),
            out("Steam Streaming Microphone", true),
            out("Steam Streaming Speakers", true),
        ];
        assert_eq!(
            virtual_output(&outputs).unwrap().display_name,
            "Steam Streaming Speakers"
        );
    }
}
