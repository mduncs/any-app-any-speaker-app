use crate::policy::{self, select_processes, validate_mute_membership, Process};
use crate::{events, failures, hal, identity, io, permission, resample, tap};
use audio_types::*;
use objc2_core_audio::*;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering::*},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct MacBackend {
    mixers: Mutex<BTreeMap<AppId, Mixer>>,
    subscriptions: Mutex<Vec<events::Subscription>>,
    identities: Arc<Mutex<identity::Cache>>,
    meters: Arc<Mutex<crate::meters::Registry>>,
    mixer_audibility: Audibility,
    errors: Arc<Mutex<VecDeque<BackendError>>>,
}
impl Default for MacBackend {
    fn default() -> Self {
        Self::with_mixer_audibility(Audibility::Audible)
    }
}
impl MacBackend {
    /// Timing extension kept outside the frozen Backend trait.
    pub fn capture_with_latency(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
        low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        let input = self
            .input(target, options, low_latency)
            .map_err(|e| failures::capture(target, e))?;
        let latency = RenderStream::latency_frames(&input.input.io) as f64 * 1000.
            / input.input.io.state.format.sample_rate as f64;
        Ok((Box::new(input), Some(latency)))
    }
    pub fn output_with_period(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
        low_latency: bool,
    ) -> Result<(Box<dyn RenderStream>, u32), BackendError> {
        let stream = if low_latency {
            let device = tap::Tap::render_device(&output.0)?;
            hal::small_private_buffer(device.aggregate);
            let mut stream = io::Io::start(device.aggregate, format, false, audibility)?;
            let physical = self.output_device(output)?;
            let scope = kAudioObjectPropertyScopeOutput;
            // The aggregate's own latency does not describe the endpoint
            // behind it. Include its unchanged hardware buffer and safety.
            let endpoint_latency = hal::device_latency_frames(physical, scope);
            stream.add_device_latency(endpoint_latency);
            stream.private_device = Some(device);
            stream.supervise_output(output.clone(), self.errors.clone());
            self.meters
                .lock()
                .map_err(|_| BackendError::Os("Audio levels are unavailable.".into()))?
                .output(output.clone(), &stream.state.meter);
            stream
        } else {
            self.render(output, format, audibility)?
        };
        let period = stream.period_frames();
        Ok((Box::new(stream), period))
    }
    pub fn new() -> Self {
        Self::default()
    }
    /// The daemon must pass its own audibility here, including for local mixers.
    pub fn with_mixer_audibility(audibility: Audibility) -> Self {
        Self {
            mixers: Mutex::new(BTreeMap::new()),
            subscriptions: Mutex::new(Vec::new()),
            identities: Arc::new(Mutex::new(identity::Cache::default())),
            meters: Arc::new(Mutex::new(crate::meters::Registry::default())),
            mixer_audibility: audibility,
            errors: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
    fn worker_backend(&self) -> Self {
        Self {
            identities: self.identities.clone(),
            meters: self.meters.clone(),
            errors: self.errors.clone(),
            ..Self::with_mixer_audibility(self.mixer_audibility)
        }
    }
    /// Real peaks only for existing app captures/mixers and backend-owned outputs.
    /// Local-only activity is `AppInfo::is_playing`; an absent peak is unknown.
    pub fn meter_snapshot(&self) -> Result<crate::MeterSnapshot, BackendError> {
        self.meters
            .lock()
            .map(|mut meters| meters.snapshot())
            .map_err(|_| BackendError::Os("Audio levels are unavailable.".into()))
    }
    // Only inventory and output monitoring need a live playing flag. The
    // 20 ms membership refresh must still verify every owner, including
    // quiet helpers, but probing output activity there does no useful work.
    fn processes(&self) -> Result<Vec<Process>, BackendError> {
        let mut items = self.process_identities()?;
        for item in &mut items {
            item.playing = hal::scalar::<u32>(item.object, kAudioProcessPropertyIsRunningOutput)
                .unwrap_or(0)
                != 0;
        }
        Ok(items)
    }

    fn process_identities(&self) -> Result<Vec<Process>, BackendError> {
        self.scan_owners(None)
    }
    fn scan_owners(&self, only: Option<(&AppId, &[u32])>) -> Result<Vec<Process>, BackendError> {
        let mut result = Vec::new();
        let mut alive = Vec::new();
        let mut cache = self
            .identities
            .lock()
            .map_err(|_| BackendError::Os("App identities are unavailable.".into()))?;
        let now = std::time::Instant::now();
        for object in hal::ids(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        )? {
            if let Some((app, current)) = only {
                // Never take the shortcut for a current tap member, even
                // if another scan has already observed a change of owner.
                if !current.contains(&object) {
                    if let Some(pid) = cache.skip_foreign(object, app, now, identity::start_time) {
                        alive.push(pid);
                        continue;
                    }
                }
            }
            // A process may exit between any two property reads. Skip only that entry.
            let Ok(pid) = hal::scalar::<i32>(object, kAudioProcessPropertyPID) else {
                continue;
            };
            if pid <= 0 {
                continue;
            }
            let start = identity::start_time(pid as u32);
            alive.push(pid as u32);
            let bundle = hal::string(object, kAudioProcessPropertyBundleID)
                .map(|s| s.to_string())
                .unwrap_or_default();
            let mut stable = true;
            let resolved = cache.get_or_resolve(object, pid as u32, start, &bundle, || {
                let resolved = identity::resolve(pid as u32, &bundle);
                stable = start == identity::start_time(pid as u32);
                resolved
            });
            // A process that exits/reuses its PID during a cache miss waits for
            // the next pass instead of admitting a potentially wrong owner.
            if !stable {
                continue;
            }
            result.push(Process {
                object,
                pid: pid as u32,
                bundle,
                id: resolved.id,
                name: resolved.name,
                ambiguous: resolved.ambiguous,
                app_path: resolved.app_path,
                playing: false,
            });
        }
        cache.retain(&alive);
        Ok(result)
    }
    fn output_device(&self, output: &OutputId) -> Result<u32, BackendError> {
        for id in hal::ids(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        )? {
            if hal::string(id, kAudioDevicePropertyDeviceUID)
                .is_ok_and(|s| s.to_string() == output.0)
            {
                return Ok(id);
            }
        }
        Err(BackendError::OutputNotFound(output.clone()))
    }
    fn render(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<io::Io, BackendError> {
        let id = self.output_device(output)?;
        let native = hal::output_format(id)?;
        if native != format {
            return Err(BackendError::FormatUnsupported(format));
        }
        let mut io = io::Io::start(id, format, false, audibility)?;
        io.supervise_output(output.clone(), self.errors.clone());
        self.meters
            .lock()
            .map_err(|_| BackendError::Os("Audio levels are unavailable.".into()))?
            .output(output.clone(), &io.state.meter);
        Ok(io)
    }
    fn render_with_mute_gate(
        &self,
        output: &OutputId,
        format: Format,
        gate: Arc<AtomicBool>,
        device_tap: Arc<crate::device_tap::TapSlot>,
    ) -> Result<io::Io, BackendError> {
        let id = self.output_device(output)?;
        let native = hal::output_format(id)?;
        if native != format {
            return Err(BackendError::FormatUnsupported(format));
        }
        let io = io::Io::start_with_mute_gate(
            id,
            format,
            false,
            self.mixer_audibility,
            gate,
            device_tap,
        )?;
        self.meters
            .lock()
            .map_err(|_| BackendError::Os("Audio levels are unavailable.".into()))?
            .output(output.clone(), &io.state.meter);
        Ok(io)
    }
    fn input(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
        low_latency: bool,
    ) -> Result<ManagedInput, BackendError> {
        let target = policy::with_exclusions(target, &options.exclude)?;
        let target = &target;
        if let Permission::Missing(why) = self.capture_permission() {
            return Err(BackendError::PermissionMissing(why));
        }
        let own = hal::own_process()?;
        let processes = self.process_identities()?;
        let (ids, exclude) = select_processes(&processes, own, std::process::id(), target)?;
        if options.mute_locally {
            validate_mute_membership(&processes, target)?;
        }
        if options.mute_locally && !tap::supports_restore() {
            return Err(BackendError::Os(
                "Keeping an app muted across relaunches requires macOS 26 or later.".into(),
            ));
        }
        let restore = options
            .mute_locally
            .then(|| policy::restore_bundles(&processes, target));
        let input = self.start_input_with_period(
            &ids,
            exclude,
            options.mute_locally,
            restore.as_deref(),
            low_latency,
        )?;
        if let CaptureTarget::App(app) = target {
            self.meters
                .lock()
                .map_err(|_| BackendError::Os("Audio levels are unavailable.".into()))?
                .app(app.clone(), &input.io.state.meter);
        }
        ManagedInput::new(
            self.worker_backend(),
            input,
            target.clone(),
            own,
            policy::Membership {
                processes: ids,
                bundles: restore.unwrap_or_default(),
            },
            options.mute_locally,
        )
    }
    fn start_input(
        &self,
        ids: &[u32],
        exclude: bool,
        mute: bool,
        restore: Option<&[String]>,
    ) -> Result<io::Input, BackendError> {
        self.start_input_with_period(ids, exclude, mute, restore, false)
    }
    fn start_input_with_period(
        &self,
        ids: &[u32],
        exclude: bool,
        mute: bool,
        restore: Option<&[String]>,
        low_latency: bool,
    ) -> Result<io::Input, BackendError> {
        let tap = tap::Tap::create(ids, exclude, mute)?;
        if low_latency {
            hal::small_private_buffer(tap.aggregate);
        }
        if let Some(bundles) = restore {
            tap::configure_restore(tap.tap, bundles)?;
        }
        let asbd = hal::scalar(tap.tap, kAudioTapPropertyFormat)?;
        let format = hal::format(&asbd)?;
        let native = hal::format(&hal::stream_format(
            tap.aggregate,
            kAudioObjectPropertyScopeInput,
        )?)?;
        if native != format {
            return Err(BackendError::FormatUnsupported(native));
        }
        let io = io::Io::start(tap.aggregate, format, true, Audibility::DigitalSilence)?;
        Ok(io::Input { io, _tap: tap })
    }
    fn change_mixer(
        &self,
        app: &AppId,
        volume: Option<f32>,
        muted: Option<bool>,
    ) -> Result<(), BackendError> {
        if volume.is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v)) {
            return Err(BackendError::Os(
                "App volume must be between 0 and 1.".into(),
            ));
        }
        let mut mixers = self
            .mixers
            .lock()
            .map_err(|_| BackendError::Os("The app mixer is unavailable.".into()))?;
        if let Some(mixer) = mixers.get_mut(app) {
            if let Some(v) = volume {
                mixer.control.gain.store(v.to_bits(), Release);
            }
            if let Some(m) = muted {
                mixer.control.muted.store(m, Release);
            }
            if mixer.control.gain.load(Acquire) == 1.0f32.to_bits()
                && !mixer.control.muted.load(Acquire)
            {
                mixers.remove(app);
            }
            return Ok(());
        }
        if volume.unwrap_or(1.0) == 1.0 && !muted.unwrap_or(false) {
            return Ok(());
        }
        let mixer = Mixer::new(self, app, volume.unwrap_or(1.0), muted.unwrap_or(false))?;
        mixers.insert(app.clone(), mixer);
        Ok(())
    }
    /// Fail closed before any proof signal: a virtual transport is mandatory and
    /// every process reading this device must be an explicitly owned proof process.
    #[doc(hidden)]
    pub fn verify_proof_output(
        &self,
        output: &OutputId,
        allowed_readers: &[u32],
    ) -> Result<(), BackendError> {
        let device = self.output_device(output)?;
        if hal::string(device, kAudioObjectPropertyName)?.to_string() != "BlackHole 2ch"
            || hal::scalar::<u32>(device, kAudioDevicePropertyTransportType)?
                != kAudioDeviceTransportTypeVirtual
        {
            return Err(BackendError::Os(
                "Proof signals require BlackHole 2ch with a verified virtual transport.".into(),
            ));
        }
        let inventory = std::process::Command::new("/bin/ps")
            .args(["-A", "-o", "comm="])
            .output()
            .map_err(|e| BackendError::Os(format!("Cannot check for SonoBus: {e}")))?;
        if !inventory.status.success()
            || String::from_utf8_lossy(&inventory.stdout)
                .lines()
                .any(|s| s.to_ascii_lowercase().contains("sonobus"))
        {
            return Err(BackendError::Os(
                "Close SonoBus before running the virtual-device proof.".into(),
            ));
        }
        self.verify_proof_readers(output, allowed_readers)
    }
    #[doc(hidden)]
    pub fn verify_proof_readers(
        &self,
        output: &OutputId,
        allowed_readers: &[u32],
    ) -> Result<(), BackendError> {
        let device = self.output_device(output)?;
        for object in hal::ids(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyProcessObjectList,
            kAudioObjectPropertyScopeGlobal,
        )? {
            let pid = hal::scalar::<i32>(object, kAudioProcessPropertyPID)?;
            if allowed_readers.contains(&(pid as u32)) {
                continue;
            }
            let inputs = hal::ids(
                object,
                kAudioProcessPropertyDevices,
                kAudioObjectPropertyScopeInput,
            )?;
            // Refuse even an idle reader: it could start consuming as soon as the signal begins.
            if inputs.contains(&device) {
                return Err(BackendError::Os(format!("Process {pid} has BlackHole open for input. Close its input before running the proof.")));
            }
        }
        Ok(())
    }
    #[doc(hidden)]
    pub fn verify_proof_writers(
        &self,
        output: &OutputId,
        allowed: &[u32],
    ) -> Result<(), BackendError> {
        let device = self.output_device(output)?;
        for p in self.process_identities()? {
            if !allowed.contains(&p.pid)
                && hal::ids(
                    p.object,
                    kAudioProcessPropertyDevices,
                    kAudioObjectPropertyScopeOutput,
                )?
                .contains(&device)
            {
                return Err(BackendError::Os(format!(
                    "Process {} also writes to BlackHole; the crash witness would be ambiguous.",
                    p.pid
                )));
            }
        }
        Ok(())
    }
    /// Only for the explicitly granted crash proof; never asks for microphone permission.
    #[doc(hidden)]
    pub fn monitor_virtual_for_proof(
        &self,
        output: &OutputId,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        if let Permission::Missing(why) = permission::microphone_preflight() {
            return Err(BackendError::PermissionMissing(why));
        }
        self.verify_proof_output(output, &[])?;
        let device = self.output_device(output)?;
        let format = hal::format(&hal::stream_format(device, kAudioObjectPropertyScopeInput)?)?;
        Ok(Box::new(io::Io::start(
            device,
            format,
            true,
            Audibility::DigitalSilence,
        )?))
    }
    /// Capture exactly the proof child, even if several processes share a bundle ID.
    #[doc(hidden)]
    pub fn capture_process_for_proof(
        &self,
        pid: u32,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        self.capture_process_for_proof_with_mute(pid, false)
    }
    #[doc(hidden)]
    pub fn capture_process_for_proof_with_mute(
        &self,
        pid: u32,
        mute: bool,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        if let Permission::Missing(why) = self.capture_permission() {
            return Err(BackendError::PermissionMissing(why));
        }
        let own = hal::own_process()?;
        let process = self
            .processes()?
            .into_iter()
            .find(|p| p.pid == pid && p.pid != std::process::id() && p.object != own)
            .ok_or_else(|| BackendError::AppNotFound(AppId(format!("pid:{pid}"))))?;
        self.start_input(&[process.object], false, mute, None)
            .map(|s| Box::new(s) as _)
    }
    /// Shared by the explicit Backend request and interactive --grant-and-prove.
    /// May show the system recording permission prompt; never used by preflight/capture.
    #[doc(hidden)]
    pub fn request_permission_for_proof(&self) -> Result<(), BackendError> {
        if self.capture_permission() == Permission::Granted {
            return Ok(());
        }
        // An empty unmuted tap requests permission without reading any application.
        // Permission is requested when recording starts, not merely by creating a tap.
        let input = self.start_input(&[], false, false, None)?;
        thread::sleep(Duration::from_millis(250));
        drop(input);
        Ok(())
    }
}
/// Reading HAL properties does not register an IOProc or activate a microphone.
/// Exclude virtual/aggregate devices: they can include our own playback.
fn input_devices() -> Result<Vec<(u32, InputInfo)>, BackendError> {
    let system = kAudioObjectSystemObject as u32;
    let default = hal::scalar::<u32>(system, kAudioHardwarePropertyDefaultInputDevice).unwrap_or(0);
    Ok(hal::ids(
        system,
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    )?
    .into_iter()
    .filter_map(|device| {
        let scope = kAudioObjectPropertyScopeInput;
        if hal::ids(device, kAudioDevicePropertyStreams, scope)
            .ok()?
            .is_empty()
        {
            return None;
        }
        let kind = hal::scalar::<u32>(device, kAudioDevicePropertyTransportType).ok()?;
        if kind == kAudioDeviceTransportTypeVirtual || kind == kAudioDeviceTransportTypeAggregate {
            return None;
        }
        Some((
            device,
            InputInfo {
                id: InputId(
                    hal::string(device, kAudioDevicePropertyDeviceUID)
                        .ok()?
                        .to_string(),
                ),
                display_name: hal::string(device, kAudioObjectPropertyName)
                    .ok()?
                    .to_string(),
                is_default: device == default,
                sample_rate: hal::scalar::<f64>(device, kAudioDevicePropertyNominalSampleRate)
                    .ok()? as u32,
                channels: hal::device_channels(device, scope).ok()?,
            },
        ))
    })
    .collect())
}

impl Backend for MacBackend {
    fn output_processes(&self, excluding: &[AppId]) -> Result<Vec<OutputProcess>, BackendError> {
        Ok(self
            .processes()?
            .into_iter()
            .filter(|p| p.playing && !excluding.contains(&p.id))
            .map(|p| OutputProcess {
                pid: p.pid,
                app: p.id,
                display_name: p.name,
            })
            .collect())
    }
    fn observe_process(&self, pid: u32) -> Result<Box<dyn CaptureStream>, BackendError> {
        // The direct process-object path uses a private Unmuted tap and never
        // installs persistent mute membership. Dropping the stream destroys it.
        self.capture_process_for_proof_with_mute(pid, false)
    }
    fn app_output(&self, app: &AppId) -> Result<Option<AppOutput>, BackendError> {
        let default = hal::scalar::<u32>(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyDefaultOutputDevice,
        )
        .unwrap_or(0);
        for p in self.process_identities()?.iter().filter(|p| &p.id == app) {
            for device in hal::ids(
                p.object,
                kAudioProcessPropertyDevices,
                kAudioObjectPropertyScopeOutput,
            )? {
                if let Ok(uid) = hal::string(device, kAudioDevicePropertyDeviceUID) {
                    return Ok(Some(AppOutput {
                        output: OutputId(uid.to_string()),
                        follows_default: device == default,
                    }));
                }
            }
        }
        Ok(None)
    }
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        Ok(policy::list_apps(self.processes()?, std::process::id()))
    }
    fn list_inputs(&self) -> Result<Vec<InputInfo>, BackendError> {
        Ok(input_devices()?.into_iter().map(|(_, info)| info).collect())
    }
    fn capture_input(
        &self,
        input: &InputId,
        _low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        // The signed menu app requests access only after Send. Never ask here,
        // and never use a process tap or change a shared device's frame size.
        if let Permission::Missing(why) = permission::microphone_preflight() {
            return Err(BackendError::PermissionMissing(why));
        }
        let (device, _) = input_devices()?
            .into_iter()
            .find(|(_, info)| info.id == *input)
            .ok_or_else(|| BackendError::Os("The selected input disconnected.".into()))?;
        let format = hal::device_format(device, kAudioObjectPropertyScopeInput).map_err(|_| {
            BackendError::Os("This input needs a native floating-point audio format.".into())
        })?;
        if !(1..=8).contains(&format.channels) || !(8_000..=192_000).contains(&format.sample_rate) {
            return Err(BackendError::FormatUnsupported(format));
        }
        // A duplex IOProc disables every output stream before starting.
        let io = io::Io::start(device, format, true, Audibility::DigitalSilence)?;
        let latency = RenderStream::latency_frames(&io) as f64 * 1000. / format.sample_rate as f64;
        Ok((Box::new(io), Some(latency)))
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        let default = hal::scalar::<u32>(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyDefaultOutputDevice,
        )
        .unwrap_or(0);
        let mut outputs = Vec::new();
        for id in hal::ids(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        )? {
            let Ok(streams) = hal::ids(
                id,
                kAudioDevicePropertyStreams,
                kAudioObjectPropertyScopeOutput,
            ) else {
                continue;
            };
            if streams.is_empty() {
                continue;
            }
            let (Ok(uid), Ok(name), Ok(rate)) = (
                hal::string(id, kAudioDevicePropertyDeviceUID),
                hal::string(id, kAudioObjectPropertyName),
                hal::scalar::<f64>(id, kAudioDevicePropertyNominalSampleRate),
            ) else {
                continue;
            };
            outputs.push(OutputInfo {
                id: OutputId(uid.to_string()),
                is_virtual: hal::scalar::<u32>(id, kAudioDevicePropertyTransportType)
                    .is_ok_and(|t| t == kAudioDeviceTransportTypeVirtual),
                display_name: name.to_string(),
                is_default: id == default,
                sample_rate: rate as u32,
                channels: hal::output_channels(id)
                    .map_err(|e| BackendError::Output(OutputId(uid.to_string()), e.to_string()))?,
            });
        }
        outputs.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(outputs)
    }
    fn capture_permission(&self) -> Permission {
        permission::preflight()
    }
    fn request_capture_permission(&self) -> Permission {
        match self.request_permission_for_proof() {
            Ok(()) => self.capture_permission(),
            Err(e) => Permission::Missing(format!(
                "Could not request System Audio Recording access: {e}"
            )),
        }
    }
    fn capture(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        self.input(target, options, false)
            .map(|s| Box::new(s) as _)
            .map_err(|e| failures::capture(target, e))
    }
    fn open_output(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        self.render(output, format, audibility)
            .map(|s| Box::new(s) as _)
            .map_err(|e| failures::output(output, e))
    }
    fn set_app_muted(&self, app: &AppId, muted: bool) -> Result<(), BackendError> {
        self.change_mixer(app, None, Some(muted))
            .map_err(|e| failures::app(app, e))
    }
    fn set_app_volume(&self, app: &AppId, volume: f32) -> Result<(), BackendError> {
        self.change_mixer(app, Some(volume), None)
            .map_err(|e| failures::app(app, e))
    }
    fn subscribe(&self, callback: Box<dyn Fn(BackendEvent) + Send + Sync>) {
        if let Ok(mut subscriptions) = self.subscriptions.lock() {
            subscriptions.push(events::Subscription::new(callback));
        }
    }
    fn take_errors(&self) -> Vec<BackendError> {
        self.errors
            .lock()
            .map(|mut errors| errors.drain(..).collect())
            .unwrap_or_default()
    }
}
/// Diagnostics for daemon supervision. A retained setting never silently resets on an IO failure.
#[derive(Clone, Debug, Default)]
pub struct MixerStatus {
    pub output: Option<OutputId>,
    pub not_bit_exact: bool,
    pub error: Option<String>,
}
impl MacBackend {
    fn report(&self, transition: &mut failures::Transition, next: Option<BackendError>) {
        if let Some(error) = transition.update(next) {
            if let Ok(mut errors) = self.errors.lock() {
                if errors.len() == 64 {
                    errors.pop_front();
                }
                errors.push_back(error);
            }
        }
    }
    /// Installs the final-boundary proof instrument on an existing local mixer.
    /// Survives device/rate rebuilds. Returns false when no mixer exists.
    pub fn set_mixer_device_tap(&self, app: &AppId, tap: DeviceTap) -> bool {
        let Ok(mixers) = self.mixers.lock() else {
            return false;
        };
        let Some(mixer) = mixers.get(app) else {
            return false;
        };
        mixer.control.device_tap.set(tap);
        true
    }
    pub fn mixer_status(&self, app: &AppId) -> Option<MixerStatus> {
        self.mixers
            .lock()
            .ok()?
            .get(app)?
            .control
            .status
            .lock()
            .ok()
            .map(|s| s.clone())
    }
    fn app_output(&self, app: &AppId) -> Result<u32, BackendError> {
        let mut devices = Vec::new();
        let mut found = false;
        for p in self
            .process_identities()?
            .into_iter()
            .filter(|p| &p.id == app)
        {
            found = true;
            devices.extend(hal::ids(
                p.object,
                kAudioProcessPropertyDevices,
                kAudioObjectPropertyScopeOutput,
            )?);
        }
        if !found {
            return Err(BackendError::AppNotFound(app.clone()));
        }
        devices.sort_unstable();
        devices.dedup();
        match devices.as_slice() {
            [device] => Ok(*device),
            [] => Err(BackendError::Os("The app has no known output yet. Start playback before changing its volume.".into())),
            _ => Err(BackendError::Os("This app uses several outputs. Its volume cannot be changed without moving its audio.".into())),
        }
    }
}
struct MixerControl {
    device_tap: Arc<crate::device_tap::TapSlot>,
    gain: AtomicU32,
    muted: Arc<AtomicBool>,
    stop: AtomicBool,
    status: Mutex<MixerStatus>,
}
struct Mixer {
    control: Arc<MixerControl>,
    worker: Option<JoinHandle<()>>,
}
impl Mixer {
    fn new(
        backend: &MacBackend,
        app: &AppId,
        gain: f32,
        muted: bool,
    ) -> Result<Self, BackendError> {
        // Verify the actual app destination before muting or redirecting anything.
        let device = backend.app_output(app)?;
        let output = OutputId(hal::string(device, kAudioDevicePropertyDeviceUID)?.to_string());
        let format = hal::output_format(device)?;
        let mute_gate = Arc::new(AtomicBool::new(muted));
        let device_tap = Arc::new(crate::device_tap::TapSlot::default());
        let render = backend.render_with_mute_gate(
            &output,
            format,
            mute_gate.clone(),
            device_tap.clone(),
        )?;
        let capture = backend.input(
            &CaptureTarget::App(app.clone()),
            &CaptureOptions {
                mute_locally: true,
                ..CaptureOptions::default()
            },
            false,
        )?;
        if capture.format().channels != format.channels {
            return Err(BackendError::FormatUnsupported(capture.format()));
        }
        let control = Arc::new(MixerControl {
            device_tap,
            gain: AtomicU32::new(gain.to_bits()),
            muted: mute_gate,
            stop: AtomicBool::new(false),
            status: Mutex::new(MixerStatus {
                output: Some(output),
                not_bit_exact: capture.format() != format,
                error: None,
            }),
        });
        let state = control.clone();
        let app = app.clone();
        let backend = backend.worker_backend();
        let worker = thread::Builder::new()
            .name("coreaudio-app-mixer".into())
            .spawn(move || {
                let mut capture = capture;
                let mut render = Some(render);
                let mut device = device;
                let mut format = format;
                let mut input_format = capture.format();
                let mut converter = resample::Resampler::new(
                    input_format.sample_rate,
                    format.sample_rate,
                    format.channels,
                );
                let mut converted = Vec::new();
                let mut pending = Vec::new();
                let mut consumed = 0;
                let mut buffer = vec![0.0; 1024 * format.channels as usize];
                let mut tick = 0;
                let mut output_problem = None;
                let mut transition = failures::Transition::default();
                let report = |problem: Option<BackendError>, transition: &mut failures::Transition| {
                    let problem = problem.map(|e| failures::mixer(&app, e));
                    if let Ok(mut status) = state.status.lock() {
                        status.error = problem.as_ref().and_then(|e| {
                            (!matches!(e, BackendError::Notice(_))).then(|| e.to_string())
                        });
                    }
                    backend.report(transition, problem);
                };
                while !state.stop.load(Acquire) {
                    // A single malformed callback permanently freezes this IO.
                    // Release its muting tap on failure so local playback resumes.
                    if capture.input.io.layout_faults() != 0 {
                        report(Some(BackendError::App(app.clone(), "App capture received an unsupported buffer layout. Local playback has been restored.".into())), &mut transition);
                        break;
                    }
                    if render.as_ref().is_some_and(|r| r.layout_faults() != 0 || r.stalled()) {
                        let output = hal::string(device, kAudioDevicePropertyDeviceUID)
                            .map(|uid| OutputId(uid.to_string()));
                        let why = "The app mixer output stopped accepting audio. Local playback has been restored.".to_string();
                        report(Some(match output {
                            Ok(output) => BackendError::Output(output, why),
                            Err(_) => BackendError::App(app.clone(), why),
                        }), &mut transition);
                        break;
                    }
                    // Supervise both the original device and the app's current destination.
                    // Keep the muting tap alive during rebuild; headphones never receive full-volume fallback.
                    if tick % 25 == 0 {
                        let next = backend.app_output(&app).and_then(|d| {
                            let f = hal::output_format(d).map_err(|e| {
                                match hal::string(d, kAudioDevicePropertyDeviceUID) {
                                    Ok(uid) => failures::output(&OutputId(uid.to_string()), e),
                                    Err(_) => failures::app(&app, e),
                                }
                            })?;
                            Ok((d, f))
                        });
                        match next {
                            Ok((d, f))
                                if d != device
                                    || f != format
                                    || render.is_none()
                                    || render.as_ref().is_some_and(|r| r.format_changed()) =>
                            {
                                render = None;
                                let result = hal::string(d, kAudioDevicePropertyDeviceUID)
                                    .and_then(|uid| {
                                        let output = OutputId(uid.to_string());
                                        if f.channels != input_format.channels {
                                            return Err(BackendError::FormatUnsupported(f));
                                        }
                                        let r = backend.render_with_mute_gate(&output, f, state.muted.clone(), state.device_tap.clone())
                                            .map_err(|e| failures::output(&output, e))?;
                                        Ok((r, output))
                                    });
                                match result {
                                    Ok((r, output)) => {
                                        device = d;
                                        format = f;
                                        render = Some(r);
                                        converter = resample::Resampler::new(
                                            input_format.sample_rate,
                                            format.sample_rate,
                                            format.channels,
                                        );
                                        pending.clear();
                                        consumed = 0;
                                        output_problem = None;
                                        if let Ok(mut s) = state.status.lock() {
                                            s.output = Some(output);
                                            s.not_bit_exact = input_format != format;
                                            s.error = None;
                                        }
                                    }
                                    Err(e) => {
                                        output_problem = Some(e);
                                    }
                                }
                            }
                            Err(e) => {
                                render = None;
                                output_problem = Some(e);
                            }
                            _ => { output_problem = None; }
                        }
                    }
                    tick += 1;
                    if capture.format() != input_format || capture.input.io.format_changed() {
                        match backend.input(
                            &CaptureTarget::App(app.clone()),
                            &CaptureOptions { mute_locally: true, ..CaptureOptions::default() },
                            false,
                        ) {
                            Ok(next) if next.format().channels == format.channels => {
                                // Overlap the replacement tap so rebuilding never restores full-volume playback.
                                capture = next;
                                input_format = capture.format();
                                converter = resample::Resampler::new(
                                    input_format.sample_rate,
                                    format.sample_rate,
                                    format.channels,
                                );
                                pending.clear();
                                consumed = 0;
                                if let Ok(mut s) = state.status.lock() {
                                    s.not_bit_exact = input_format != format;
                                    s.error = None;
                                }
                            }
                            result => {
                                let why = match result {
                                    Err(e) => e.to_string(),
                                    _ => "The app changed its channel layout.".into(),
                                };
                                report(Some(BackendError::App(app.clone(), why)), &mut transition);
                                thread::sleep(Duration::from_millis(50));
                                continue;
                            }
                        }
                    }
                    if !capture.valid.load(Acquire) {
                        render = None;
                        let why = capture.error.lock().ok().and_then(|e| e.clone()).unwrap_or_else(|| "App capture could not keep its process membership or buffer format current.".into());
                        report(Some(BackendError::App(app.clone(), why)), &mut transition);
                        thread::sleep(Duration::from_millis(10)); continue;
                    }
                    report(output_problem.clone(), &mut transition);
                    if let Some(r) = render.as_mut() {
                        if consumed == pending.len() {
                            let n = capture.read(&mut buffer);
                            let gain = if state.muted.load(Acquire) {
                                0.0
                            } else {
                                f32::from_bits(state.gain.load(Acquire))
                            };
                            for sample in &mut buffer[..n] {
                                *sample *= gain;
                            }
                            if input_format != format {
                                converter.convert(&buffer[..n], &mut converted);
                                pending.clear();
                                pending.extend_from_slice(&converted);
                            } else {
                                pending.clear();
                                pending.extend_from_slice(&buffer[..n]);
                            }
                            consumed = 0;
                        }
                        consumed += r.write(&pending[consumed..]);
                    } else {
                        let _ = capture.read(&mut buffer);
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                // Stop renderer before destroying capture's aggregate and muting tap.
                drop(render);
                drop(capture);
            })
            .map_err(|e| BackendError::Os(format!("Could not start the app mixer: {e}")))?;
        Ok(Self {
            control,
            worker: Some(worker),
        })
    }
}
impl Drop for Mixer {
    fn drop(&mut self) {
        self.control.stop.store(true, Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct ManagedInput {
    input: io::Input,
    stop: Arc<AtomicBool>,
    valid: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
}
impl ManagedInput {
    fn new(
        backend: MacBackend,
        input: io::Input,
        target: CaptureTarget,
        own: u32,
        mut current: policy::Membership,
        mute: bool,
    ) -> Result<Self, BackendError> {
        let stop = Arc::new(AtomicBool::new(false));
        let valid = Arc::new(AtomicBool::new(true));
        let error = Arc::new(Mutex::new(None));
        let failure = error.clone();
        let stopped = stop.clone();
        let usable = valid.clone();
        let tap = input._tap.tap;
        let worker = thread::Builder::new()
            .name("coreaudio-process-membership".into())
            .spawn(move || {
                let mut transition = failures::Transition::default();
                while !stopped.load(Acquire) {
                    let only = match &target {
                        CaptureTarget::App(app) => Some((app, current.processes.as_slice())),
                        CaptureTarget::EverythingExcept(_) => None,
                    };
                    let next = backend.scan_owners(only).and_then(|ps| {
                        policy::Membership::resolve(&ps, own, std::process::id(), &target, mute)
                    });
                    let result = next.and_then(|next| {
                        current.refresh(next, !usable.load(Acquire), |next| {
                            usable.store(false, Release);
                            tap::update_membership(
                                tap,
                                &next.processes,
                                mute.then_some(next.bundles.as_slice()),
                            )
                        })
                    });
                    backend.report(
                        &mut transition,
                        result
                            .as_ref()
                            .err()
                            .cloned()
                            .map(|e| failures::capture(&target, e)),
                    );
                    match result {
                        Ok(()) => {
                            usable.store(true, Release);
                            if let Ok(mut e) = failure.lock() {
                                *e = None;
                            }
                        }
                        Err(e) => {
                            if let Ok(mut error) = failure.lock() {
                                *error = Some(e.to_string());
                            }
                            usable.store(false, Release);
                            let _ = tap::update_processes(tap, &[]);
                            current.processes.clear();
                        }
                    }
                    thread::sleep(policy::MEMBERSHIP_REFRESH);
                }
            })
            .map_err(|e| BackendError::Os(format!("Could not supervise app processes: {e}")))?;
        Ok(Self {
            input,
            stop,
            valid,
            error,
            worker: Some(worker),
        })
    }
}
impl CaptureStream for ManagedInput {
    fn format(&self) -> Format {
        self.input.format()
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        if self.valid.load(Acquire) && self.input.io.layout_faults() == 0 {
            self.input.read(out)
        } else {
            0
        }
    }
    fn stats(&self) -> CaptureStats {
        let mut s = self.input.stats();
        s.glitches += u64::from(!self.valid.load(Acquire)) + self.input.io.layout_faults();
        s
    }
}
impl Drop for ManagedInput {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Read-only A/B on this Mac. No tap, output, app names or permission requests.
    #[test]
    #[ignore = "manual Core Audio membership cost comparison"]
    fn measure_membership_poll() {
        let backend = MacBackend::new();
        let mut elapsed = [Duration::ZERO; 2];
        let mut counts = [0usize; 2];
        let mut stable = 0;
        for round in 0..=200 {
            let mut membership = [Vec::new(), Vec::new()];
            for mode in [round % 2, 1 - round % 2] {
                let start = std::time::Instant::now();
                let rows = if mode == 0 {
                    backend.processes().unwrap()
                } else {
                    backend.process_identities().unwrap()
                };
                if round != 0 {
                    elapsed[mode] += start.elapsed();
                    counts[mode] += rows.len();
                }
                membership[mode] = rows
                    .into_iter()
                    .map(|p| (p.object, p.pid, p.id, p.ambiguous))
                    .collect();
            }
            if membership[0] == membership[1] {
                stable += 1;
            }
        }
        assert!(stable > 0 && counts[0] > 0 && counts[1] > 0);
        println!("200 polls per mode, full {:?}, identity only {:?}, rows {:?}, identical pairs {stable}/201",
            elapsed[0], elapsed[1], counts);
    }

    #[test]
    fn finished_worker_does_not_erase_other_mixer_setting() {
        let backend = MacBackend::new();
        let app = AppId("app".into());
        let worker = thread::spawn(|| {});
        while !worker.is_finished() {
            thread::yield_now();
        }
        backend.mixers.lock().unwrap().insert(
            app.clone(),
            Mixer {
                control: Arc::new(MixerControl {
                    device_tap: Arc::new(crate::device_tap::TapSlot::default()),
                    gain: AtomicU32::new(0.25f32.to_bits()),
                    muted: Arc::new(AtomicBool::new(true)),
                    stop: AtomicBool::new(false),
                    status: Mutex::new(MixerStatus {
                        error: Some("Disconnected".into()),
                        ..Default::default()
                    }),
                }),
                worker: Some(worker),
            },
        );
        backend.set_app_volume(&app, 0.5).unwrap();
        backend.set_app_muted(&app, false).unwrap();
        let mixers = backend.mixers.lock().unwrap();
        let control = &mixers.get(&app).unwrap().control;
        assert_eq!(f32::from_bits(control.gain.load(Acquire)), 0.5);
        assert!(!control.muted.load(Acquire));
        assert!(control.status.lock().unwrap().error.is_some());
    }
    #[test]
    fn volume_rejects_nonfinite_and_out_of_range_without_audio() {
        let backend = MacBackend::new();
        for v in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
            assert!(backend.set_app_volume(&AppId("missing".into()), v).is_err());
        }
    }
    #[test]
    #[ignore = "explicit silent device test; requires BlackHole 2ch"]
    fn blackhole_digital_silence_clock() {
        let backend = MacBackend::new();
        let output = backend
            .list_outputs()
            .unwrap()
            .into_iter()
            .find(|o| o.display_name == "BlackHole 2ch" && o.is_virtual)
            .expect("BlackHole 2ch is required");
        let mut stream = backend
            .open_output(
                &output.id,
                Format {
                    sample_rate: output.sample_rate,
                    channels: 2,
                },
                Audibility::DigitalSilence,
            )
            .unwrap();
        let n = stream.write(&[0.5; 4096]);
        thread::sleep(Duration::from_millis(250));
        let frames = stream.frames_played();
        println!(
            "BlackHole: queued {n} samples; {frames} device frames; {} underruns",
            stream.underruns()
        );
        assert!(frames >= output.sample_rate as u64 / 10);
        assert!(stream.underruns() > 0);
    }
}
