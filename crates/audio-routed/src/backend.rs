//! One shared backend and one controller-owned capture/mixer lease per app.
mod feed;
use audio_types::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Instant,
};

pub const TEST_APP: &str = "test:music";
// Explicit test-source mode only. Unlike the ephemeral music fixture this
// identity exercises the ordinary saved-route restart path.
const PERSISTENT_TEST_APP: &str = "test:resume-music";
pub fn is_test_app(app: &str) -> bool {
    matches!(app, TEST_APP | PERSISTENT_TEST_APP)
}
#[derive(Clone, Copy)]
struct Preference {
    volume: f32,
    muted: bool,
    captured: bool,
    applied: bool,
}
impl Default for Preference {
    fn default() -> Self {
        Self {
            volume: 1.,
            muted: false,
            captured: false,
            applied: false,
        }
    }
}
type InventoryCallback = Box<dyn Fn(BackendEvent) + Send + Sync>;
pub struct Shared {
    pub replay: Arc<crate::replay::Hub>,
    native: std::sync::RwLock<Arc<dyn Backend>>,
    controls: Mutex<BTreeMap<AppId, Preference>>,
    pub test_source: bool,
    pub audibility: Audibility,
    notices: Mutex<Vec<BackendError>>,
    exclusions: Mutex<Vec<AppId>>,
    inventory: Mutex<(Vec<AppInfo>, Vec<OutputInfo>)>,
    inputs: Mutex<Result<Vec<InputInfo>, BackendError>>,
    feed: Mutex<Option<feed::Slot>>,
    app_peaks: Mutex<BTreeMap<AppId, [f32; 2]>>,
    output_peaks: Mutex<BTreeMap<OutputId, [f32; 2]>>,
    meters_updated: Mutex<Option<Instant>>,
    subscribers: Mutex<Vec<InventoryCallback>>,
    #[cfg(windows)]
    windows: std::sync::OnceLock<Arc<backend_windows::WindowsBackend>>,
    #[cfg(windows)]
    retry_native: bool,
    #[cfg(target_os = "macos")]
    mac: Option<Arc<backend_mac::MacBackend>>,
}
#[derive(Clone)]
pub struct Inventory(pub Arc<Shared>);
impl Shared {
    pub fn app_icon(&self, app: &AppInfo) -> Option<Vec<u8>> {
        #[cfg(windows)]
        if self.windows.get().is_some() {
            return backend_windows::app_icon(app);
        }
        #[cfg(target_os = "macos")]
        if self.mac.is_some() {
            return backend_mac::app_icon(app);
        }
        let _ = app;
        None
    }
    pub fn network(&self) -> Option<route_control::Network> {
        #[cfg(windows)]
        let value = backend_windows::network();
        #[cfg(target_os = "macos")]
        let value = backend_mac::network();
        #[cfg(not(any(windows, target_os = "macos")))]
        let value: Option<(&str, Option<f64>)> = None;
        value.map(|(kind, band_ghz)| route_control::Network {
            kind: kind.into(),
            band_ghz,
        })
    }

    pub fn create(
        kind: &str,
        test_source: bool,
        audibility: Audibility,
    ) -> Result<Arc<Self>, String> {
        #[allow(unused_mut)]
        let mut notices = vec![];
        #[cfg(windows)]
        let windows = std::sync::OnceLock::new();
        #[cfg(target_os = "macos")]
        let mut mac = None;
        let native: Arc<dyn Backend> = match kind {
            "null" => Arc::new(backend_null::NullBackend::default()),
            #[cfg(windows)]
            "native" => {
                match backend_windows::WindowsBackend::new() {
                    Ok(backend) => {
                        match backend.recover() {
                            Ok(0) => (),
                            Ok(_) => notices.push(BackendError::Notice("Some closed apps still have saved audio settings to restore. Recovery will retry when they reopen their audio.".into())),
                            Err(error) => notices.push(BackendError::Notice(format!("Audio settings recovery will retry: {error}"))),
                        }
                        let backend = Arc::new(backend);
                        let _ = windows.set(backend.clone());
                        backend
                    }
                    Err(error) => {
                        notices.push(BackendError::Notice(format!("The audio service is unavailable; retrying: {error}")));
                        Arc::new(Unavailable)
                    }
                }
            }
            #[cfg(target_os = "macos")]
            "native" => {
                let backend = Arc::new(backend_mac::MacBackend::with_mixer_audibility(audibility));
                mac = Some(backend.clone());
                backend
            }
            _ => return Err("This platform has no requested audio backend. Use --backend null for a silent timer.".into()),
        };
        let shared = Arc::new(Self {
            replay: Arc::new(crate::replay::Hub::default()),
            native: std::sync::RwLock::new(native),
            controls: Mutex::new(BTreeMap::new()),
            test_source,
            audibility,
            notices: Mutex::new(notices),
            exclusions: Mutex::new(vec![]),
            inventory: Mutex::new((vec![], vec![])),
            inputs: Mutex::new(Ok(vec![])),
            feed: Mutex::new(None),
            app_peaks: Mutex::new(BTreeMap::new()),
            output_peaks: Mutex::new(BTreeMap::new()),
            meters_updated: Mutex::new(None),
            subscribers: Mutex::new(vec![]),
            #[cfg(windows)]
            windows,
            #[cfg(windows)]
            retry_native: kind == "native",
            #[cfg(target_os = "macos")]
            mac,
        });
        if let Err(error) = shared.refresh_inventory() {
            shared
                .notices
                .lock()
                .unwrap()
                .push(BackendError::Notice(format!(
                    "Audio inventory is unavailable; retrying: {error}"
                )));
        }
        let (events, notifications) = std::sync::mpsc::channel();
        let keep_events = events.clone();
        shared.native().subscribe(Box::new(move |event| {
            let _ = events.send(event);
        }));
        let weak = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("audio-inventory".into())
            .spawn(move || {
                let _keep_events = keep_events;
                loop {
                    let event = notifications
                        .recv_timeout(std::time::Duration::from_secs(1))
                        .ok();
                    let Some(shared) = weak.upgrade() else {
                        break;
                    };
                    if let Err(error) = shared.refresh_inventory() {
                        let mut errors = shared.notices.lock().unwrap();
                        if errors.len() < 64 {
                            errors.push(error);
                        }
                    }
                    if let Some(event) = event {
                        for callback in shared.subscribers.lock().unwrap().iter() {
                            callback(event.clone());
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        crate::replay::start(Arc::downgrade(&shared))?;
        Ok(shared)
    }
    pub(crate) fn native(&self) -> Arc<dyn Backend> {
        self.native.read().unwrap().clone()
    }
    fn refresh_inventory(&self) -> Result<(), BackendError> {
        // OS enumeration/recovery can stall. Never hold the controller's mutex
        // across it: authenticated media health must keep flowing meanwhile.
        #[cfg(windows)]
        if self.windows.get().is_none() && self.retry_native {
            let backend = Arc::new(backend_windows::WindowsBackend::new()?);
            let _ = backend.recover();
            *self.native.write().unwrap() = backend.clone();
            let _ = self.windows.set(backend);
        }
        let apps = self.native().list_apps()?;
        let outputs = self.native().list_outputs()?;
        self.controls
            .lock()
            .unwrap()
            .retain(|id, p| p.captured || apps.iter().any(|a| &a.id == id));
        *self.inventory.lock().unwrap() = (apps, outputs);
        // Structural notifications may arrive in bursts. Meter calls are still
        // cached at most once per second, independent of inventory refreshes.
        let mut updated = self.meters_updated.lock().unwrap();
        if updated.is_none_or(|time| time.elapsed() >= std::time::Duration::from_secs(1)) {
            // Do not query every endpoint again for bursts of app notifications.
            // A device inventory error can't block ordinary app/output routing.
            let inputs = self.native().list_inputs();
            *self.inputs.lock().unwrap() = inputs;
            #[cfg(windows)]
            if let Some(backend) = self.windows.get() {
                let (apps, outputs) = backend.meter_snapshot()?;
                *self.app_peaks.lock().unwrap() = apps;
                *self.output_peaks.lock().unwrap() = outputs;
            }
            #[cfg(target_os = "macos")]
            if let Some(backend) = &self.mac {
                let (apps, outputs) = backend.meter_snapshot()?;
                *self.app_peaks.lock().unwrap() = apps;
                *self.output_peaks.lock().unwrap() = outputs;
            }
            *updated = Some(Instant::now());
        }
        Ok(())
    }
    pub fn app_levels(&self, app: &str) -> [f32; 2] {
        self.app_peaks
            .lock()
            .unwrap()
            .get(&AppId(app.into()))
            .copied()
            .unwrap_or_default()
    }
    pub fn output_levels(&self, output: &str) -> [f32; 2] {
        self.output_peaks
            .lock()
            .unwrap()
            .get(&OutputId(output.into()))
            .copied()
            .unwrap_or_default()
    }
    fn apply(&self, app: &AppId, p: Preference) -> Result<(), BackendError> {
        if is_test_app(&app.0) {
            return Ok(());
        }
        if !p.applied && p.volume == 1. && !p.muted {
            return Ok(());
        }
        if p.captured && !self.capture_mixes_natively(&app.0) {
            return Ok(());
        }
        self.native().set_app_volume(app, p.volume)?;
        self.native().set_app_muted(app, p.muted)
    }
    pub fn set_exclusions(&self, apps: &[AppId]) -> bool {
        let mut apps = apps.to_vec();
        apps.sort();
        apps.dedup();
        let mut old = self.exclusions.lock().unwrap();
        if *old == apps {
            return false;
        }
        *old = apps;
        true
    }
    pub fn capture(
        self: &Arc<Self>,
        app: &AppId,
        mute_locally: bool,
        low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), String> {
        if route_control::is_input(&app.0) {
            // Never inherit an app's permission, suppression, gain or replay
            // monitoring lease. Resolve one exact, currently listed native UID.
            let id = self
                .inputs
                .lock()
                .unwrap()
                .as_ref()
                .ok()
                .and_then(|inputs| {
                    inputs
                        .iter()
                        .find(|i| route_control::input_source_id(&i.id) == app.0)
                        .map(|i| i.id.clone())
                })
                .ok_or("The chosen input disconnected. Choose an available device.")?;
            return self
                .native()
                .capture_input(&id, low_latency)
                .map_err(|error| match error {
                    BackendError::PermissionMissing(why) => why,
                    BackendError::FormatUnsupported(_) => {
                        "Choose an input with 1–8 channels at 8–192 kHz.".into()
                    }
                    other => other.to_string(),
                });
        }
        // Retry must reach the OS preflight even if an earlier capture lease
        // is still retiring after a failed attempt. Never request permission here.
        if !is_test_app(&app.0) {
            if let Permission::Missing(why) = self.native().capture_permission() {
                return Err(why);
            }
        }
        let mut controls = self
            .controls
            .lock()
            .map_err(|_| "The app mixer is unavailable.")?;
        let p = controls.entry(app.clone()).or_default();
        if p.captured {
            return Err("This app already has a capture owner.".into());
        }
        if is_test_app(&app.0) {
            if !self.test_source {
                return Err("The test source is disabled.".into());
            }
            p.captured = true;
            return Ok((
                Box::new(Lease {
                    inner: Box::new(TestCapture {
                        start: Instant::now(),
                        position: 0,
                    }),
                    envelope: self.replay.register(app),
                    shared: self.clone(),
                    app: app.clone(),
                }),
                Some(0.),
            ));
        }
        // Release the local Mac mixer before opening the remote muted tap.
        if p.applied && !self.capture_mixes_natively(&app.0) {
            self.native()
                .set_app_volume(app, 1.)
                .map_err(|e| e.to_string())?;
            self.native()
                .set_app_muted(app, false)
                .map_err(|e| e.to_string())?;
        }
        let target = CaptureTarget::App(app.clone());
        let options = CaptureOptions {
            mute_locally,
            exclude: self.exclusions.lock().unwrap().clone(),
        };
        let captured = self.capture_timed(&target, &options, low_latency);
        match captured {
            Ok((inner, latency)) => {
                p.captured = true;
                Ok((
                    Box::new(Lease {
                        inner,
                        envelope: self.replay.register(app),
                        shared: self.clone(),
                        app: app.clone(),
                    }),
                    latency,
                ))
            }
            Err(error) => {
                let _ = self.apply(app, *p);
                Err(error.to_string())
            }
        }
    }
    fn capture_timed(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
        low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        #[cfg(windows)]
        if let Some(backend) = self.windows.get() {
            let capture = backend.capture_stream_with_mode(target, options, low_latency)?;
            let d = capture.diagnostics();
            // The QPC timeline's deliberate hold is capture latency too.
            // Timeline release is scheduled from the source QPC timestamp;
            // its deliberate hold already covers the driver's delivery period.
            let latency = Some(
                d.stream_latency_frames
                    .unwrap_or(0)
                    .max(d.capture_hold_frames) as f64
                    / 48.,
            );
            return Ok((Box::new(capture), latency));
        }
        #[cfg(target_os = "macos")]
        if let Some(backend) = &self.mac {
            return backend.capture_with_latency(target, options, low_latency);
        }
        let _ = low_latency;
        self.native().capture(target, options).map(|s| (s, None))
    }
    pub fn open_output(
        &self,
        id: &OutputId,
        format: Format,
        low_latency: bool,
    ) -> Result<(Box<dyn RenderStream>, u32), String> {
        if route_control::is_input_feed(&id.0) {
            return self
                .feed
                .lock()
                .unwrap()
                .as_mut()
                .ok_or("The audio reader disconnected.")?
                .open(id, format);
        }
        #[cfg(windows)]
        if let Some(backend) = self.windows.get() {
            let stream = if low_latency {
                backend.low_latency_output_stream(id, format, self.audibility)
            } else {
                backend.output_stream(id, format, self.audibility)
            }
            .map_err(|e| e.to_string())?;
            let period = stream.diagnostics().device_period_frames;
            return Ok((Box::new(stream), period));
        }
        #[cfg(target_os = "macos")]
        if let Some(backend) = &self.mac {
            return backend
                .output_with_period(id, format, self.audibility, low_latency)
                .map_err(|e| e.to_string());
        }
        let _ = low_latency;
        self.native()
            .open_output(id, format, self.audibility)
            .map(|s| (s, format.sample_rate / 500))
            .map_err(|e| e.to_string())
    }
    pub fn outputs(&self) -> Result<Vec<OutputInfo>, String> {
        let mut outputs = self.inventory.lock().unwrap().1.clone();
        // Only the media adapter sees this as a sink. It never appears in
        // normal app/output inventory or as a candidate for the OS default.
        if let Some(feed) = self.feed.lock().unwrap().as_ref().filter(|f| f.live()) {
            outputs.push(feed.output.clone());
        }
        Ok(outputs)
    }
    pub fn capture_mixes_natively(&self, app: &str) -> bool {
        #[cfg(windows)]
        {
            self.windows.get().is_some() && !is_test_app(app) && !route_control::is_input(app)
        }
        #[cfg(not(windows))]
        {
            let _ = app;
            false
        }
    }
    pub fn mixer_runtime(&self, app: &AppId) -> serde_json::Value {
        #[cfg(target_os = "macos")]
        if let Some(status) = self.mac.as_ref().and_then(|m| m.mixer_status(app)) {
            return serde_json::json!({"output":status.output.map(|o|o.0),"not_bit_exact":status.not_bit_exact,"error":status.error,"peak":self.app_peaks.lock().unwrap().get(app).copied()});
        }
        #[cfg(target_os = "macos")]
        if self.mac.is_some() {
            return serde_json::json!({"peak":self.app_peaks.lock().unwrap().get(app).copied()});
        }
        let _ = app;
        serde_json::Value::Null
    }
}
#[cfg(windows)]
struct Unavailable;
#[cfg(windows)]
impl Backend for Unavailable {
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        Err(BackendError::Os(
            "The Windows audio service is unavailable; retrying.".into(),
        ))
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        self.list_apps().map(|_| vec![])
    }
    fn capture_permission(&self) -> Permission {
        Permission::Missing("The Windows audio service is unavailable; retrying.".into())
    }
    fn capture(
        &self,
        _: &CaptureTarget,
        _: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        Err(BackendError::Os(
            "Audio capture is unavailable; retrying.".into(),
        ))
    }
    fn open_output(
        &self,
        _: &OutputId,
        _: Format,
        _: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        Err(BackendError::Os(
            "Audio output is unavailable; retrying.".into(),
        ))
    }
    fn set_app_muted(&self, _: &AppId, _: bool) -> Result<(), BackendError> {
        Ok(())
    }
    fn set_app_volume(&self, _: &AppId, _: f32) -> Result<(), BackendError> {
        Ok(())
    }
    fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
}
struct Lease {
    envelope: Arc<Mutex<crate::replay::Envelope>>,
    inner: Box<dyn CaptureStream>,
    shared: Arc<Shared>,
    app: AppId,
}
impl CaptureStream for Lease {
    fn format(&self) -> Format {
        self.inner.format()
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        let n = self.inner.read(out);
        if self
            .shared
            .replay
            .sampling
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            if let Ok(mut envelope) = self.envelope.try_lock() {
                envelope.push(&out[..n], self.inner.format(), Instant::now());
            }
        }
        n
    }
    fn stats(&self) -> CaptureStats {
        self.inner.stats()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        // Release the muting tap/policy before returning app controls home.
        let placeholder = Box::new(TestCapture {
            start: Instant::now(),
            position: 0,
        });
        self.shared.replay.remove(&self.app);
        drop(std::mem::replace(&mut self.inner, placeholder));
        if let Ok(mut controls) = self.shared.controls.lock() {
            if let Some(p) = controls.get_mut(&self.app) {
                p.captured = false;
                let _ = self.shared.apply(&self.app, *p);
            }
        }
    }
}
struct TestCapture {
    start: Instant,
    position: u64,
}
impl CaptureStream for TestCapture {
    fn format(&self) -> Format {
        Format::DEFAULT
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        let produced = (self.start.elapsed().as_secs_f64() * 48000.) as u64;
        let frames = produced
            .saturating_sub(self.position)
            .min((out.len() / 2) as u64) as usize;
        let signal = audio_harness::Signal::default();
        for (f, pair) in out[..frames * 2].chunks_exact_mut(2).enumerate() {
            for (c, s) in pair.iter_mut().enumerate() {
                *s = signal.sample(self.position + f as u64, c as u16);
            }
        }
        self.position += frames as u64;
        frames * 2
    }
    fn stats(&self) -> CaptureStats {
        CaptureStats {
            frames_captured: self.position,
            ..CaptureStats::default()
        }
    }
}
impl Backend for Inventory {
    fn offer_input_feed(&self, sink: InputFeedSink) -> Result<(), BackendError> {
        let mut slot = self.0.feed.lock().unwrap();
        if slot.as_ref().is_some_and(feed::Slot::live) {
            return Err(BackendError::Os(
                "Another audio reader is already connected.".into(),
            ));
        }
        *slot = Some(feed::Slot::from(sink));
        Ok(())
    }
    fn input_feed_live(&self, id: &str) -> bool {
        self.0
            .feed
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|f| f.output.id.0 == id && f.live())
    }
    fn list_inputs(&self) -> Result<Vec<InputInfo>, BackendError> {
        self.0.inputs.lock().unwrap().clone()
    }
    fn app_output(&self, app: &AppId) -> Result<Option<AppOutput>, BackendError> {
        self.0.native().app_output(app)
    }
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        let mut apps = self.0.inventory.lock().unwrap().0.clone();
        if self.0.test_source {
            for id in [TEST_APP, PERSISTENT_TEST_APP] {
                apps.push(AppInfo {
                    id: AppId(id.into()),
                    display_name: "Test music source".into(),
                    pids: vec![],
                    is_playing: true,
                });
            }
        }
        Ok(apps)
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        Ok(self.0.inventory.lock().unwrap().1.clone())
    }
    fn capture_permission(&self) -> Permission {
        self.0.native().capture_permission()
    }
    fn request_capture_permission(&self) -> Permission {
        self.0.native().request_capture_permission()
    }
    fn capture(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        self.0.native().capture(target, options)
    }
    fn open_output(
        &self,
        id: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        self.0.native().open_output(id, format, audibility)
    }
    fn set_app_volume(&self, app: &AppId, volume: f32) -> Result<(), BackendError> {
        let mut controls = self
            .0
            .controls
            .lock()
            .map_err(|_| BackendError::Os("The app mixer is unavailable.".into()))?;
        let mut p = *controls.entry(app.clone()).or_default();
        p.volume = volume;
        p.applied |= volume != 1.;
        self.0.apply(app, p)?;
        controls.insert(app.clone(), p);
        Ok(())
    }
    fn set_app_muted(&self, app: &AppId, muted: bool) -> Result<(), BackendError> {
        let mut controls = self
            .0
            .controls
            .lock()
            .map_err(|_| BackendError::Os("The app mixer is unavailable.".into()))?;
        let mut p = *controls.entry(app.clone()).or_default();
        p.muted = muted;
        p.applied |= muted;
        self.0.apply(app, p)?;
        controls.insert(app.clone(), p);
        Ok(())
    }
    fn subscribe(&self, callback: Box<dyn Fn(BackendEvent) + Send + Sync>) {
        self.0.subscribers.lock().unwrap().push(callback)
    }
    fn take_errors(&self) -> Vec<BackendError> {
        let mut errors = self.0.native().take_errors();
        errors.append(&mut self.0.notices.lock().unwrap());
        errors.truncate(64);
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    struct Held {
        entered: mpsc::Sender<()>,
        release: Arc<AtomicBool>,
    }
    impl Backend for Held {
        fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
            self.entered.send(()).unwrap();
            while !self.release.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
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
            panic!("no capture in inventory test")
        }
        fn open_output(
            &self,
            _: &OutputId,
            _: Format,
            _: Audibility,
        ) -> Result<Box<dyn RenderStream>, BackendError> {
            panic!("no output in inventory test")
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
    fn stalled_os_inventory_does_not_block_controller_reads() {
        let (entered, ready) = mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            replay: Arc::new(crate::replay::Hub::default()),
            native: std::sync::RwLock::new(Arc::new(Held {
                entered,
                release: release.clone(),
            })),
            controls: Mutex::new(BTreeMap::new()),
            test_source: false,
            audibility: Audibility::DigitalSilence,
            notices: Mutex::new(vec![]),
            exclusions: Mutex::new(vec![]),
            inventory: Mutex::new((
                vec![AppInfo {
                    id: AppId("cached".into()),
                    display_name: "Cached app".into(),
                    pids: vec![],
                    is_playing: false,
                }],
                vec![],
            )),
            inputs: Mutex::new(Ok(vec![])),
            feed: Mutex::new(None),
            app_peaks: Mutex::new(BTreeMap::new()),
            output_peaks: Mutex::new(BTreeMap::new()),
            meters_updated: Mutex::new(None),
            subscribers: Mutex::new(vec![]),
            #[cfg(windows)]
            windows: std::sync::OnceLock::new(),
            #[cfg(windows)]
            retry_native: false,
            #[cfg(target_os = "macos")]
            mac: None,
        });
        let updating = shared.clone();
        let refresh = std::thread::spawn(move || updating.refresh_inventory());
        ready
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let (send, result) = mpsc::channel();
        let inventory = Inventory(shared);
        let reader = std::thread::spawn(move || send.send(inventory.list_apps()).unwrap());
        let read = result.recv_timeout(std::time::Duration::from_millis(250));
        release.store(true, Ordering::Release);
        refresh.join().unwrap().unwrap();
        reader.join().unwrap();
        assert_eq!(
            read.expect("cached read waited on the OS").unwrap()[0].id.0,
            "cached"
        );
    }
}
