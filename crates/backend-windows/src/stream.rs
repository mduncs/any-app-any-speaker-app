// Adapted from AudioNet (MIT), crates/audionet-wasapi/src/capture.rs. See third_party/audionet/LICENSE.
// Adapted from AudioNet (MIT), crates/audionet-wasapi/src/render.rs. See third_party/audionet/LICENSE.
use crate::{
    control::{report, Errors},
    platform::*,
    ring::Ring,
};
use audio_types::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{
            AtomicBool, AtomicPtr, AtomicU64,
            Ordering::{AcqRel, Relaxed},
        },
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    core::{implement, Interface, Ref, HRESULT},
    Win32::{
        Foundation::WAIT_FAILED,
        Media::Audio::*,
        System::{
            Com::{StructuredStorage::*, *},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
            Variant::VT_BLOB,
        },
    },
};

#[derive(Clone, Debug, Default)]
pub struct StreamDiagnostics {
    pub failure: Option<BackendError>,
    pub mmcss_pro_audio: bool,
    pub device_buffer_frames: u32,
    pub device_period_frames: u32,
    pub stream_latency_frames: Option<u32>,
    pub capture_hold_frames: u32,
    pub minimum_period_frames: Option<u32>,
    pub low_latency_error: Option<String>,
    /// Number of buffers released with AUDCLNT_BUFFERFLAGS_SILENT.
    pub silent_releases: u64,
}
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    started: AtomicBool,
    ended: AtomicBool,
    frames: AtomicU64,
    losses: AtomicU64,
    glitches: AtomicU64,
    silent: AtomicU64,
    diagnostics: Mutex<StreamDiagnostics>,
}
impl Shared {
    fn diagnostics(&self) -> StreamDiagnostics {
        let mut d = self
            .diagnostics
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default();
        d.silent_releases = self.silent.load(Relaxed);
        d
    }
}
struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            bounded_join(t);
        }
    }
}
// A driver/COM call can stall even after stop is set. Keep all worker-owned
// resources on that worker and detach it after a short grace period.
fn bounded_join(thread: JoinHandle<()>) {
    let deadline = Instant::now() + Duration::from_millis(50);
    while !thread.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    if thread.is_finished() {
        let _ = thread.join();
    }
}
fn launch(
    name: &str,
    errors: Errors,
    scope: CaptureOrOutput,
    job: impl FnOnce(&Shared, mpsc::SyncSender<Result<(), BackendError>>) -> Result<(), BackendError>
        + Send
        + 'static,
) -> Result<Worker, BackendError> {
    let shared = Arc::new(Shared::default());
    let state = shared.clone();
    let (ready, receiver) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let result = (|| {
                let _com = Com::enter()?;
                let _mmcss = Mmcss::enter()?;
                if let Ok(mut d) = state.diagnostics.lock() {
                    d.mmcss_pro_audio = true;
                }
                job(&state, ready.clone())
            })();
            if let Err(e) = result {
                let e = scope.error(e);
                if let Ok(mut d) = state.diagnostics.lock() {
                    d.failure = Some(e.clone());
                }
                if state.started.load(Relaxed) {
                    report(&errors, e.clone());
                }
                let _ = ready.send(Err(e));
            }
            state.ended.store(true, Relaxed);
        })
        .map_err(|e| BackendError::Os(format!("Could not start the audio thread: {e}")))?;
    let worker = Worker {
        shared,
        thread: Some(thread),
    };
    match receiver.recv() {
        Ok(Ok(())) => Ok(worker),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(BackendError::Os(
            "The audio worker stopped while starting.".into(),
        )),
    }
}
enum CaptureOrOutput {
    Input,
    Capture(CaptureTarget),
    Output(OutputId),
}
impl CaptureOrOutput {
    fn error(&self, e: BackendError) -> BackendError {
        match self {
            Self::Capture(CaptureTarget::App(app)) => app_error(app, e),
            Self::Capture(_) | Self::Input => e,
            Self::Output(output) => BackendError::Output(output.clone(), e.to_string()),
        }
    }
}
fn event() -> Result<Handle, BackendError> {
    unsafe { CreateEventW(None, false, false, None) }
        .map(Handle)
        .map_err(|e| error("create the audio event", e))
}
fn float_format(f: Format) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 3,
        nChannels: f.channels,
        nSamplesPerSec: f.sample_rate,
        nAvgBytesPerSec: f.sample_rate * f.channels as u32 * 4,
        nBlockAlign: f.channels * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

// GetMixFormat owns the packed header (and any extension) until CoTaskMemFree.
// Input and output both keep the endpoint mix format; neither requests loopback,
// a Windows format converter, nor changes an endpoint's default format.
unsafe fn native_format(mix: *const WAVEFORMATEX) -> Option<Format> {
    let native = unsafe { *mix };
    let is_float = native.wFormatTag == 3
        || (native.wFormatTag == 0xfffe
            && native.cbSize >= 22
            && unsafe { (*(mix as *const WAVEFORMATEXTENSIBLE)).SubFormat }
                == windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71));

    (is_float
        && native.wBitsPerSample == 32
        && u32::from(native.nBlockAlign) == u32::from(native.nChannels) * 4)
        .then_some(Format {
            sample_rate: native.nSamplesPerSec,
            channels: native.nChannels,
        })
}
unsafe fn initialize_endpoint(
    client: &IAudioClient,
    mix: *const WAVEFORMATEX,
    low_latency: bool,
    s: &Shared,
) -> windows::core::Result<Option<u32>> {
    let mut selected_period = None;
    if low_latency {
        let result = (|| -> windows::core::Result<u32> {
            let client3: IAudioClient3 = client.cast()?;
            let (mut default, mut fundamental, mut minimum, mut maximum) = (0, 0, 0, 0);
            unsafe {
                client3.GetSharedModeEnginePeriod(
                    mix,
                    &mut default,
                    &mut fundamental,
                    &mut minimum,
                    &mut maximum,
                )?;
            }
            if let Ok(mut d) = s.diagnostics.lock() {
                d.minimum_period_frames = Some(minimum);
            }
            unsafe {
                client3.InitializeSharedAudioStream(
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    minimum,
                    mix,
                    None,
                )?;
            }
            Ok(minimum)
        })();
        match result {
            Ok(period) => selected_period = Some(period),
            Err(e) => {
                if let Ok(mut d) = s.diagnostics.lock() {
                    d.low_latency_error = Some(e.to_string());
                }
            }
        }
    }
    let init = if selected_period.is_some() {
        Ok(())
    } else {
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                200_000,
                0,
                mix,
                None,
            )
        }
    };

    init.map(|()| selected_period)
}

fn input_error(e: windows::core::Error) -> BackendError {
    match e.code() {
        windows::Win32::Foundation::E_ACCESSDENIED => BackendError::PermissionMissing(
            "In Windows Settings → Privacy & security → Microphone, allow desktop apps to use your microphone.".into(),
        ),
        AUDCLNT_E_DEVICE_IN_USE => BackendError::Os("Another app is using this input exclusively. Close its audio stream, then try again.".into()),
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED => BackendError::Os("The selected input disconnected or changed.".into()),
        _ => error("open the selected audio input", e),
    }
}

struct Started(IAudioClient);
impl Drop for Started {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Stop() };
    }
}

pub struct Output {
    worker: Worker,
    ring: Arc<Ring>,
    format: Format,
    latency: u32,
    tap: Arc<TapSlot>,
}
/// Ownership of a boxed callback crosses threads through one atomic pointer.
/// Only the thread which removes a pointer may use or destroy it.
#[derive(Default)]
struct TapSlot(AtomicPtr<DeviceTap>);
impl TapSlot {
    fn put(&self, tap: DeviceTap) {
        let previous = self.0.swap(Box::into_raw(Box::new(tap)), AcqRel);
        if !previous.is_null() {
            // SAFETY: swap transferred exclusive ownership of this allocation.
            drop(unsafe { Box::from_raw(previous) });
        }
    }
    fn take(&self) -> Option<Box<DeviceTap>> {
        let value = self.0.swap(std::ptr::null_mut(), AcqRel);
        if value.is_null() {
            None
        } else {
            // SAFETY: this swap is the unique removal of this allocation.
            Some(unsafe { Box::from_raw(value) })
        }
    }
}
impl Drop for TapSlot {
    fn drop(&mut self) {
        drop(self.take());
    }
}
#[derive(Clone, Copy)]
enum Boundary {
    Contract(Audibility),
    #[cfg(feature = "test-support")]
    SteamTestSignal,
}
impl Output {
    pub(crate) fn start(
        output: OutputId,
        format: Format,
        audibility: Audibility,
        errors: Errors,
    ) -> Result<Self, BackendError> {
        Self::start_inner(
            output,
            format,
            Boundary::Contract(audibility),
            errors,
            false,
        )
    }
    pub(crate) fn start_low_latency(
        output: OutputId,
        format: Format,
        audibility: Audibility,
        errors: Errors,
    ) -> Result<Self, BackendError> {
        Self::start_inner(output, format, Boundary::Contract(audibility), errors, true)
    }
    /// Test-only escape hatch for a known signal. The worker verifies the explicit
    /// endpoint ID belongs to Steam Streaming Speakers before opening anything.
    #[cfg(feature = "test-support")]
    pub fn steam_test_signal(output: &OutputId) -> Result<Self, BackendError> {
        Self::start_inner(
            output.clone(),
            Format::DEFAULT,
            Boundary::SteamTestSignal,
            Errors::default(),
            false,
        )
    }
    fn start_inner(
        output: OutputId,
        format: Format,
        boundary: Boundary,
        errors: Errors,
        low_latency: bool,
    ) -> Result<Self, BackendError> {
        if format.sample_rate == 0
            || format.sample_rate > 384_000
            || format.channels == 0
            || format.channels > 32
        {
            return Err(BackendError::FormatUnsupported(format));
        }
        let ring = Arc::new(Ring::new(
            format.sample_rate as usize / 5,
            format.channels as usize,
        ));
        let queue = ring.clone();
        let tap = Arc::new(TapSlot::default());
        let callback_slot = tap.clone();
        let (latency_tx, latency_rx) = mpsc::sync_channel(1);
        let worker = launch(
            "wasapi-render",
            errors,
            CaptureOrOutput::Output(output.clone()),
            move |s, ready| {
                #[cfg(feature = "test-support")]
                if matches!(boundary, Boundary::SteamTestSignal)
                    && !outputs()?.iter().any(|o| {
                        o.id == output
                            && o.display_name
                                .to_lowercase()
                                .contains("steam streaming speakers")
                    })
                {
                    return Err(BackendError::Os("The test signal can only use an explicitly addressed Steam Streaming Speakers endpoint.".into()));
                }
                let event = event()?;
                let device = get_device(&output)?;
                let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
                    .map_err(|e| error("open the output", e))?;
                let mix = unsafe { client.GetMixFormat() }
                    .map_err(|e| error("read the output format", e))?;
                if unsafe { native_format(mix) } != Some(format) {
                    unsafe { CoTaskMemFree(Some(mix.cast())) };
                    return Err(BackendError::FormatUnsupported(format));
                }
                let init = unsafe { initialize_endpoint(&client, mix, low_latency, s) };
                unsafe { CoTaskMemFree(Some(mix.cast())) };
                let selected_period =
                    init.map_err(|e| error("initialize playback without resampling", e))?;
                let buffer = unsafe { client.GetBufferSize() }
                    .map_err(|e| error("read the output buffer size", e))?;
                let mut period = 0;
                unsafe { client.GetDevicePeriod(Some(&mut period), None) }
                    .map_err(|e| error("read the output period", e))?;
                let latency_hns = unsafe { client.GetStreamLatency() }
                    .map_err(|e| error("read the output latency", e))?;
                // The queued device buffer adds to the hardware/engine latency.
                let latency = buffer
                    + (latency_hns.max(0) as u64 * format.sample_rate as u64 / 10_000_000) as u32;
                if let Ok(mut d) = s.diagnostics.lock() {
                    d.device_buffer_frames = buffer;
                    d.device_period_frames = selected_period.unwrap_or(
                        (period.max(0) as u64 * format.sample_rate as u64 / 10_000_000) as u32,
                    );
                    d.stream_latency_frames = Some(
                        (latency_hns.max(0) as u64 * format.sample_rate as u64 / 10_000_000) as u32,
                    );
                }
                unsafe { client.SetEventHandle(event.0) }
                    .map_err(|e| error("watch the output clock", e))?;
                let render: IAudioRenderClient = unsafe { client.GetService() }
                    .map_err(|e| error("get the output buffer", e))?;
                let clock: IAudioClock =
                    unsafe { client.GetService() }.map_err(|e| error("get the device clock", e))?;
                let frequency = unsafe { clock.GetFrequency() }
                    .map_err(|e| error("read the device clock frequency", e))?;
                if frequency == 0 {
                    return Err(BackendError::Os(
                        "The device clock reported a zero frequency.".into(),
                    ));
                }
                // Initial buffer is always digital silence, including audible streams.
                unsafe { render.GetBuffer(buffer) }.map_err(|e| error("prefill the output", e))?;
                unsafe { render.ReleaseBuffer(buffer, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) }
                    .map_err(|e| error("prefill silence", e))?;
                s.silent.fetch_add(1, Relaxed);
                unsafe { client.Start() }.map_err(|e| error("start the output", e))?;
                let started = Started(client.clone());
                let mut scratch = vec![0.0; buffer as usize * format.channels as usize];
                let _ = latency_tx.send(latency);
                s.started.store(true, Relaxed);
                let _ = ready.send(Ok(()));
                let mut device_tap: Option<Box<DeviceTap>> = None;
                while !s.stop.load(Relaxed) {
                    if unsafe { WaitForSingleObject(event.0, 50) } == WAIT_FAILED {
                        return Err(BackendError::Os(
                            "Windows could not wait for the output device.".into(),
                        ));
                    }
                    let padding = unsafe { client.GetCurrentPadding() }
                        .map_err(|e| error("read the output position", e))?;
                    let free = buffer.saturating_sub(padding);
                    if free > 0 {
                        let n = free as usize * format.channels as usize;
                        let got = queue.pop(&mut scratch[..n]);
                        scratch[got..n].fill(0.0);
                        if got < n || padding == 0 {
                            s.losses.fetch_add(1, Relaxed);
                        }
                        let data = unsafe { render.GetBuffer(free) }
                            .map_err(|e| error("get the output device buffer", e))?;
                        // SAFETY: GetBuffer grants free frames of interleaved f32 until ReleaseBuffer.
                        let dst = unsafe { std::slice::from_raw_parts_mut(data.cast::<f32>(), n) };
                        if let Some(next) = callback_slot.take() {
                            device_tap = Some(next);
                        }
                        if let Some(callback) = device_tap.as_mut() {
                            callback(&scratch[..n]);
                        }
                        let flags = match boundary {
                            Boundary::Contract(audibility) => {
                                prepare_device_buffer(audibility, &scratch[..n], dst)
                            }
                            #[cfg(feature = "test-support")]
                            Boundary::SteamTestSignal => prepare_test_buffer(&scratch[..n], dst),
                        };
                        // DigitalSilence is enforced here, at the final device boundary.
                        unsafe { render.ReleaseBuffer(free, flags) }
                            .map_err(|e| error("submit the output device buffer", e))?;
                        if flags != 0 {
                            s.silent.fetch_add(1, Relaxed);
                        }
                    }
                    let mut position = 0;
                    unsafe { clock.GetPosition(&mut position, None) }
                        .map_err(|e| error("read the device clock", e))?;
                    s.frames.store(
                        ((position as u128 * format.sample_rate as u128) / frequency as u128)
                            as u64,
                        Relaxed,
                    );
                }
                drop(started);
                drop(render);
                drop(clock);
                drop(client);
                drop(event);
                Ok(())
            },
        )?;
        let latency = latency_rx.recv().unwrap_or(0);
        Ok(Self {
            worker,
            ring,
            format,
            latency,
            tap,
        })
    }
    pub fn diagnostics(&self) -> StreamDiagnostics {
        self.worker.shared.diagnostics()
    }
}
#[cfg(feature = "test-support")]
fn prepare_test_buffer(src: &[f32], dst: &mut [f32]) -> u32 {
    // The escape hatch remains physically silent (explicit Steam only), and
    // even there no test source may exceed -80 dBFS. Fail closed on poison.
    if src.iter().any(|s| !s.is_finite() || s.abs() > 0.0001) {
        dst.fill(0.0);
        AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
    } else {
        dst.copy_from_slice(src);
        0
    }
}
fn prepare_device_buffer(audibility: Audibility, src: &[f32], dst: &mut [f32]) -> u32 {
    match audibility {
        Audibility::DigitalSilence => {
            dst.fill(0.0);
            AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
        }
        Audibility::Audible => {
            dst.copy_from_slice(src);
            0
        }
    }
}
impl RenderStream for Output {
    fn format(&self) -> Format {
        self.format
    }
    fn writable(&self) -> usize {
        if self.worker.shared.ended.load(Relaxed) {
            0
        } else {
            self.ring.writable()
        }
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        if self.worker.shared.ended.load(Relaxed) {
            0
        } else {
            self.ring.push(samples)
        }
    }
    fn frames_played(&self) -> u64 {
        self.worker.shared.frames.load(Relaxed)
    }
    fn underruns(&self) -> u64 {
        self.worker.shared.losses.load(Relaxed)
    }
    fn latency_frames(&self) -> u32 {
        self.latency
    }
    fn set_device_tap(&mut self, tap: DeviceTap) -> bool {
        self.tap.put(tap);
        true
    }
}

// The completion callback only signals readiness. GetActivateResult and all use of
// its audio client happen back on the MTA worker. windows::implement supplies agility.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion(Arc<ActivationSignal>);
struct ActivationSignal {
    event: usize,
    params: AUDIOCLIENT_ACTIVATION_PARAMS,
}
impl Drop for ActivationSignal {
    fn drop(&mut self) {
        let _ = unsafe {
            windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(
                self.event as *mut _,
            ))
        };
    }
}
impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = unsafe { SetEvent(windows::Win32::Foundation::HANDLE(self.0.event as *mut _)) };
        Ok(())
    }
}
struct Activation {
    client: IAudioClient,
    _operation: IActivateAudioInterfaceAsyncOperation,
    _completion: IActivateAudioInterfaceCompletionHandler,
}
fn activate(pid: u32, exclude: bool) -> Result<Activation, BackendError> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: if exclude {
                    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                } else {
                    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                },
            },
        },
    };
    let signal = Arc::new(ActivationSignal {
        event: unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| error("create the activation event", e))?
            .0 as usize,
        params,
    });
    let mut prop = std::mem::ManuallyDrop::new(PROPVARIANT::default());
    // This variant borrows the stack allocation: do not PropVariantClear it.
    unsafe {
        (*prop.Anonymous.Anonymous).vt = VT_BLOB;
        (*prop.Anonymous.Anonymous).Anonymous.blob = BLOB {
            cbSize: std::mem::size_of_val(&signal.params) as u32,
            pBlobData: std::ptr::from_ref(&signal.params).cast_mut().cast(),
        };
    }
    let completion: IActivateAudioInterfaceCompletionHandler = Completion(signal.clone()).into();
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &completion,
        )
    }
    .map_err(|e| {
        error(
            "activate process capture (Windows build 20348 or later is required)",
            e,
        )
    })?;
    if unsafe {
        WaitForSingleObject(
            windows::Win32::Foundation::HANDLE(signal.event as *mut _),
            10_000,
        )
    } != windows::Win32::Foundation::WAIT_OBJECT_0
    {
        return Err(BackendError::Os(
            "Windows did not finish activating process capture within 10 seconds.".into(),
        ));
    }
    let mut hr = HRESULT(0);
    let mut interface = None;
    unsafe { op.GetActivateResult(&mut hr, &mut interface) }
        .map_err(|e| error("finish process capture activation", e))?;
    hr.ok().map_err(|e| error("activate process capture", e))?;
    let unknown = interface
        .ok_or_else(|| BackendError::Os("Windows returned no process capture client.".into()))?;
    let client = unknown
        .cast()
        .map_err(|e| error("open the process capture client", e))?;
    Ok(Activation {
        client,
        _operation: op,
        _completion: completion,
    })
}
struct NativeCapture {
    // Field order keeps the event alive until every client reference is released.
    _started: Started,
    _activation: Activation,
    capture: IAudioCaptureClient,
    _event: Handle,
    clock: PacketClock,
}
impl NativeCapture {
    fn new(pid: u32, exclude: bool) -> Result<Self, BackendError> {
        let event = event()?;
        let activation = activate(pid, exclude)?;
        let client = &activation.client;
        let fmt = float_format(Format::DEFAULT);
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                1_000_000,
                0,
                &fmt,
                None,
            )
        }
        .map_err(|e| error("initialize process capture at 48000 Hz stereo", e))?;
        unsafe { client.SetEventHandle(event.0) }.map_err(|e| error("watch process audio", e))?;
        let capture =
            unsafe { client.GetService() }.map_err(|e| error("get process audio packets", e))?;
        unsafe { client.Start() }.map_err(|e| error("start process capture", e))?;
        Ok(Self {
            _started: Started(client.clone()),
            _activation: activation,
            capture,
            _event: event,
            clock: PacketClock::default(),
        })
    }
    fn drain(
        &mut self,
        timeline: &mut Timeline,
        state: &Shared,
        pace: bool,
    ) -> Result<(), BackendError> {
        loop {
            let pending = unsafe { self.capture.GetNextPacketSize() }
                .map_err(|e| error("read process capture packets", e))?;
            if pending == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;
            let mut timestamp = 0;
            let mut device_position = 0;
            unsafe {
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut device_position),
                    Some(&mut timestamp),
                )
            }
            .map_err(|e| error("get process audio samples", e))?;
            let qpc_frame = timeline.frame_at(timestamp);
            // Process loopback on this PC reports device position zero for every
            // packet. Preserve packet sample order; use QPC only to align startup
            // and identify a genuine gap, never to move individual frames.
            let (first_frame, timestamp_gap) = self.clock.start(qpc_frame, frames);
            if pace {
                timeline.clock_offset = self.clock.offset;
            }
            if timestamp_gap {
                state.glitches.fetch_add(1, Relaxed);
            }
            if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                state.glitches.fetch_add(1, Relaxed);
            }
            if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                state.glitches.fetch_add(1, Relaxed);
            } else if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                let samples =
                    unsafe { std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2) };
                timeline.add_at(first_frame, samples, state);
            } else {
                // SILENT buffers still advance the source's frame sequence.
            }
            unsafe { self.capture.ReleaseBuffer(frames) }
                .map_err(|e| error("release process audio samples", e))?;
        }
        Ok(())
    }
}

/// Mix by OS QPC timestamps; never concatenate streams from different processes.
/// Thirty milliseconds of alignment slack covers staggered loopback notifications.
struct Timeline {
    hold_frames: i128,
    origin: (u64, Instant),
    cursor: u64,
    tags: Vec<u64>,
    samples: Vec<f32>,
    scratch: Vec<f32>,
    clock_offset: i128,
}
impl Timeline {
    fn start() -> Result<Self, BackendError> {
        // WASAPI packet timestamps are QPC values converted to 100 ns units.
        // Anchor before the first packet so idle apps emit paced silence (F4).
        let mut frequency = 0;
        let mut counter = 0;
        unsafe { QueryPerformanceFrequency(&mut frequency) }
            .map_err(|e| error("read the capture clock frequency", e))?;
        unsafe { QueryPerformanceCounter(&mut counter) }
            .map_err(|e| error("read the capture clock", e))?;
        let now = Instant::now();
        let timestamp = (counter as i128 * 10_000_000 / frequency as i128) as u64;
        Ok(Self::new(timestamp, now))
    }
    fn new(timestamp: u64, now: Instant) -> Self {
        Self {
            hold_frames: 1440,
            origin: (timestamp, now),
            cursor: 0,
            tags: vec![u64::MAX; 48_000],
            samples: vec![0.0; 96_000],
            scratch: vec![0.0; 2048],
            clock_offset: 0,
        }
    }
    fn frame_at(&self, timestamp: u64) -> i128 {
        let origin = self.origin.0;
        ((timestamp as i128 - origin as i128) * 48_000 + 5_000_000) / 10_000_000
    }
    fn add_at(&mut self, first: i128, samples: &[f32], state: &Shared) {
        for (i, frame) in samples.chunks_exact(2).enumerate() {
            let pos = first + i as i128;
            if pos < self.cursor as i128 {
                state.losses.fetch_add(1, Relaxed);
                continue;
            }
            let pos = pos as u64;
            if pos >= self.cursor + self.tags.len() as u64 {
                state.losses.fetch_add(1, Relaxed);
                continue;
            }
            let slot = pos as usize % self.tags.len();
            if self.tags[slot] != pos {
                self.tags[slot] = pos;
                self.samples[slot * 2..slot * 2 + 2].copy_from_slice(frame);
            } else {
                self.samples[slot * 2] += frame[0];
                self.samples[slot * 2 + 1] += frame[1];
            }
        }
    }
    fn flush(&mut self, queue: &Ring, state: &Shared) {
        self.flush_at(Instant::now(), queue, state);
    }
    fn flush_at(&mut self, now: Instant, queue: &Ring, state: &Shared) {
        let elapsed = now.duration_since(self.origin.1);
        let elapsed_frames = (elapsed.as_nanos() * 48_000 / 1_000_000_000) as i128;
        let end = (elapsed_frames - self.hold_frames + self.clock_offset).max(0) as u64;
        while self.cursor < end {
            let frames = (end - self.cursor).min((self.scratch.len() / 2) as u64) as usize;
            for i in 0..frames {
                let p = self.cursor + i as u64;
                let slot = p as usize % self.tags.len();
                let dst = &mut self.scratch[i * 2..i * 2 + 2];
                if self.tags[slot] == p {
                    dst.copy_from_slice(&self.samples[slot * 2..slot * 2 + 2]);
                } else {
                    dst.fill(0.0);
                }
            }
            let n = queue.push(&self.scratch[..frames * 2]);
            state.frames.fetch_add(frames as u64, Relaxed);
            state.losses.fetch_add((frames - n / 2) as u64, Relaxed);
            self.cursor += frames as u64;
        }
    }
}

type CapturePlan = Vec<(u32, bool)>;
type PlanUpdates = mpsc::Receiver<Result<CapturePlan, BackendError>>;
fn capture_plan(target: &CaptureTarget, excluded: &[AppId]) -> Result<CapturePlan, BackendError> {
    let own = std::process::id();
    if matches!(target, CaptureTarget::EverythingExcept(ex) if ex.is_empty()) {
        if !excluded.is_empty() {
            return Err(BackendError::Os("Windows cannot safely exclude private apps from a machine-wide capture. Route individual apps instead.".into()));
        }
        return Ok(vec![(own, true)]);
    }
    let tree = process_tree();
    if tree.is_empty() {
        return Err(BackendError::Os("Windows could not read the process tree; capture was stopped to preserve app exclusions.".into()));
    }
    let ids: BTreeMap<_, _> = tree
        .keys()
        .filter_map(|&p| exe(p).map(|app| (p, app)))
        .collect();
    let mut blocked = BTreeSet::new();
    blocked.insert(own);
    blocked.extend(
        ids.iter()
            .filter(|(_, app)| excluded.contains(app))
            .map(|(&pid, _)| pid),
    );
    let wanted: Vec<u32> = match target {
        CaptureTarget::App(app) => {
            let app = normalize_app(&app.0);
            let pids: Vec<_> = ids
                .iter()
                .filter(|(_, a)| **a == app)
                .map(|(&p, _)| p)
                .collect();
            if pids.is_empty() {
                return Err(BackendError::AppNotFound(app));
            }
            pids
        }
        CaptureTarget::EverythingExcept(excluded) => {
            blocked.extend(
                ids.iter()
                    .filter(|(_, a)| excluded.contains(a))
                    .map(|(&p, _)| p),
            );
            sessions()?.into_iter().map(|s| s.pid).collect()
        }
    };
    validate_exclusions(&wanted, &tree, &ids, &blocked, excluded, own)?;
    let mut allowed = BTreeSet::new();
    for pid in wanted {
        if blocked.iter().any(|&b| {
            if b == own {
                pid == own
            } else {
                descendant(pid, b, &tree)
            }
        }) {
            continue;
        }
        if blocked.iter().any(|&b| descendant(b, pid, &tree)) {
            return Err(BackendError::Os("This app's process tree contains an excluded app or this audio router. Windows cannot separate those trees safely.".into()));
        }
        allowed.insert(pid);
    }
    if matches!(target, CaptureTarget::App(_)) && allowed.is_empty() {
        return Err(BackendError::Os(
            "The audio router cannot capture its own process tree.".into(),
        ));
    }
    Ok(allowed
        .iter()
        .filter(|&&p| {
            !allowed
                .iter()
                .any(|&other| p != other && descendant(p, other, &tree))
        })
        .map(|&p| (p, false))
        .collect())
}

// Quiet children count too. An unknown member cannot satisfy a Private guarantee.
fn validate_exclusions(
    roots: &[u32],
    tree: &BTreeMap<u32, u32>,
    ids: &BTreeMap<u32, AppId>,
    blocked: &BTreeSet<u32>,
    excluded: &[AppId],
    own: u32,
) -> Result<(), BackendError> {
    for &root in roots {
        for &pid in tree.keys().filter(|&&pid| descendant(pid, root, tree)) {
            if pid == own
                || blocked
                    .iter()
                    .any(|&b| b != own && descendant(pid, b, tree))
            {
                return Err(BackendError::Os("This app's process tree contains a private app or this audio router. Windows cannot separate those trees safely; capture was stopped.".into()));
            }
            if !excluded.is_empty() && !ids.contains_key(&pid) {
                return Err(BackendError::Os("Windows could not identify a member of this app's process tree; capture was stopped to protect private apps.".into()));
            }
        }
    }
    Ok(())
}
fn guard_capture_trees(roots: &[u32], excluded: &[AppId]) -> Result<(), BackendError> {
    let tree = process_tree();
    if tree.is_empty() {
        return Err(BackendError::Os(
            "Windows could not read the process tree; capture was stopped to protect private apps."
                .into(),
        ));
    }
    // Delivery checks only open handles for members of the active trees. Full
    // app discovery remains on the slower watcher, away from audio delivery.
    let ids: BTreeMap<_, _> = tree
        .keys()
        .filter(|&&pid| roots.iter().any(|&root| descendant(pid, root, &tree)))
        .filter_map(|&pid| exe(pid).map(|app| (pid, app)))
        .collect();
    let own = std::process::id();
    let mut blocked = BTreeSet::from([own]);
    blocked.extend(
        ids.iter()
            .filter(|(_, app)| excluded.contains(app))
            .map(|(&pid, _)| pid),
    );
    validate_exclusions(roots, &tree, &ids, &blocked, excluded, own)
}
pub struct Capture {
    format: Format,
    worker: Worker,
    ring: Arc<Ring>,
    release: Option<Box<dyn FnOnce() + Send>>,
}
struct PlanWatcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for PlanWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
fn watch_plan(
    target: CaptureTarget,
    excluded: Vec<AppId>,
) -> Result<(PlanWatcher, PlanUpdates), BackendError> {
    let (send, receive) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let thread = thread::Builder::new()
        .name("wasapi-capture-apps".into())
        .spawn(move || {
            let Ok(_com) = Com::enter() else {
                let _ = send.send(Err(BackendError::Os(
                    "Could not watch capture apps.".into(),
                )));
                return;
            };
            let mut previous = None;
            while !stopping.load(Relaxed) {
                let plan = capture_plan(&target, &excluded);
                if previous.as_ref() != Some(&plan) {
                    previous = Some(plan.clone());
                    if send.send(plan).is_err() {
                        break;
                    }
                }
                for _ in 0..20 {
                    if stopping.load(Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        })
        .map_err(|e| BackendError::Os(format!("Could not watch capture apps: {e}")))?;
    Ok((
        PlanWatcher {
            stop,
            thread: Some(thread),
        },
        receive,
    ))
}
impl Capture {
    /// Endpoint capture is not process loopback. The device already supplies
    /// a continuous sample clock, so there is no QPC alignment/hold or watcher.
    pub(crate) fn input(input: InputId, low_latency: bool) -> Result<Self, BackendError> {
        let (prepared, receive) = mpsc::sync_channel(1);
        // An input worker stopping is detected by its source's no-frames guard.
        // Never classify an input failure as a global app or output error.
        let worker = launch(
            "wasapi-input",
            Errors::default(),
            CaptureOrOutput::Input,
            move |s, ready| {
                let event = event()?;
                let device = get_input(&input)?;
                let client: IAudioClient =
                    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(input_error)?;
                let mix = unsafe { client.GetMixFormat() }.map_err(input_error)?;
                let Some(format) = (unsafe { native_format(mix) }).filter(|f| {
                    (1..=8).contains(&f.channels) && (8_000..=192_000).contains(&f.sample_rate)
                }) else {
                    unsafe { CoTaskMemFree(Some(mix.cast())) };
                    return Err(BackendError::Os(
                        "Choose an input with 1–8 channels at 8–192 kHz in Windows Sound settings."
                            .into(),
                    ));
                };
                let initialized = unsafe { initialize_endpoint(&client, mix, low_latency, s) };
                unsafe { CoTaskMemFree(Some(mix.cast())) };
                let selected_period = initialized.map_err(input_error)?;
                let buffer = unsafe { client.GetBufferSize() }.map_err(input_error)?;
                let mut period = 0;
                unsafe { client.GetDevicePeriod(Some(&mut period), None) }.map_err(input_error)?;
                let frames_for =
                    |hns: i64| (hns.max(0) as u64 * format.sample_rate as u64 / 10_000_000) as u32;
                if let Ok(mut d) = s.diagnostics.lock() {
                    d.device_buffer_frames = buffer;
                    d.device_period_frames = selected_period.unwrap_or_else(|| frames_for(period));
                    d.stream_latency_frames =
                        unsafe { client.GetStreamLatency() }.ok().map(frames_for);
                }
                let channels = format.channels as usize;
                let queue = Arc::new(Ring::new(format.sample_rate as usize / 5, channels));
                let silence = vec![0.; buffer as usize * channels];
                unsafe { client.SetEventHandle(event.0) }.map_err(input_error)?;
                let capture: IAudioCaptureClient =
                    unsafe { client.GetService() }.map_err(input_error)?;
                unsafe { client.Start() }.map_err(input_error)?;
                let _started = Started(client);
                if prepared.send((queue.clone(), format)).is_err() || ready.send(Ok(())).is_err() {
                    return Ok(());
                }
                while !s.stop.load(Relaxed) {
                    if unsafe { WaitForSingleObject(event.0, 20) } == WAIT_FAILED {
                        return Err(BackendError::Os(
                            "The audio input stopped responding.".into(),
                        ));
                    }
                    while !s.stop.load(Relaxed)
                        && unsafe { capture.GetNextPacketSize() }.map_err(input_error)? > 0
                    {
                        let mut data = std::ptr::null_mut();
                        let (mut frames, mut flags) = (0, 0);
                        unsafe {
                            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                        }
                        .map_err(input_error)?;
                        if frames > buffer {
                            let _ = unsafe { capture.ReleaseBuffer(frames) };
                            return Err(BackendError::Os(
                                "The audio input changed its buffer size.".into(),
                            ));
                        }
                        if flags
                            & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0
                                | AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0)
                                as u32
                            != 0
                        {
                            s.glitches.fetch_add(1, Relaxed);
                        }
                        let count = frames as usize * channels;
                        let samples =
                            if data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                                &silence[..count]
                            } else {
                                // SAFETY: the negotiated format is packed f32 and this
                                // WASAPI buffer is borrowed until ReleaseBuffer below.
                                unsafe { std::slice::from_raw_parts(data.cast::<f32>(), count) }
                            };
                        let written = queue.push(samples);
                        s.losses
                            .fetch_add(((count - written) / channels) as u64, Relaxed);
                        s.frames.fetch_add(frames as u64, Relaxed);
                        unsafe { capture.ReleaseBuffer(frames) }.map_err(input_error)?;
                    }
                }
                Ok(())
            },
        )?;
        let (ring, format) = receive
            .recv()
            .map_err(|_| BackendError::Os("The audio input stopped while starting.".into()))?;
        Ok(Self {
            worker,
            ring,
            format,
            release: None,
        })
    }
    pub(crate) fn observe(pid: u32) -> Result<Self, BackendError> {
        let tree = process_tree();
        if pid == 0
            || tree.is_empty()
            || descendant(std::process::id(), pid, &tree)
            || descendant(pid, std::process::id(), &tree)
        {
            return Err(BackendError::Os(
                "Cannot observe the audio router's process tree.".into(),
            ));
        }
        let ring = Arc::new(Ring::new(48_000, 2));
        let queue = ring.clone();
        let worker = launch(
            "wasapi-observe",
            Arc::new(Mutex::new(vec![])),
            CaptureOrOutput::Capture(CaptureTarget::App(AppId(format!("pid:{pid}")))),
            move |s, ready| {
                let mut timeline = Timeline::start()?;
                let mut client = NativeCapture::new(pid, false)?;
                s.started.store(true, Relaxed);
                let _ = ready.send(Ok(()));
                while !s.stop.load(Relaxed) {
                    if unsafe { WaitForSingleObject(client._event.0, 5) } == WAIT_FAILED {
                        return Err(BackendError::Os("Cannot wait for observed audio.".into()));
                    }
                    client.drain(&mut timeline, s, true)?;
                    timeline.flush(&queue, s);
                }
                Ok(())
            },
        )?;
        Ok(Self {
            worker,
            ring,
            release: None,
            format: Format::DEFAULT,
        })
    }
    pub(crate) fn start(
        target: CaptureTarget,
        excluded: Vec<AppId>,
        errors: Errors,
        low_latency: bool,
    ) -> Result<Self, BackendError> {
        let excluded = excluded
            .iter()
            .map(|app| normalize_app(&app.0))
            .collect::<Vec<_>>();
        let ring = Arc::new(Ring::new(48_000, 2));
        let queue = ring.clone();
        let worker = launch(
            "wasapi-process-capture",
            errors,
            CaptureOrOutput::Capture(target.clone()),
            move |s, ready| {
                let mut timeline = Timeline::start()?;
                let mut clients = BTreeMap::new();
                for (pid, exclude) in capture_plan(&target, &excluded)? {
                    clients.insert((pid, exclude), NativeCapture::new(pid, exclude)?);
                }
                if let Ok(mut d) = s.diagnostics.lock() {
                    d.stream_latency_frames = clients
                        .values()
                        .filter_map(|c| unsafe { c._started.0.GetStreamLatency().ok() })
                        .max()
                        .map(|ns| (ns.max(0) as u64 * 48_000 / 10_000_000) as u32);
                    d.device_period_frames = clients
                        .values()
                        .filter_map(|c| {
                            let mut period = 0;
                            unsafe {
                                c._started.0.GetDevicePeriod(Some(&mut period), None).ok()?;
                            }
                            Some((period.max(0) as u64 * 48_000 / 10_000_000) as u32)
                        })
                        .max()
                        .unwrap_or(0);
                    if low_latency {
                        // Process-loopback implementations may not expose
                        // GetDevicePeriod. Keep two ordinary 10 ms periods
                        // in that case, rather than assuming sub-10 ms IO.
                        timeline.hold_frames = (d.device_period_frames.max(480) * 2) as i128;
                    }
                    d.capture_hold_frames = timeline.hold_frames as u32;
                }
                let (_watcher, plans) = watch_plan(target.clone(), excluded.clone())?;
                s.started.store(true, Relaxed);
                let _ = ready.send(Ok(()));
                while !s.stop.load(Relaxed) {
                    while let Ok(plan) = plans.try_recv() {
                        let plan = plan?;
                        clients.retain(|pid, _| plan.contains(pid));
                        for pid in plan {
                            if let std::collections::btree_map::Entry::Vacant(e) =
                                clients.entry(pid)
                            {
                                e.insert(NativeCapture::new(pid.0, pid.1)?);
                            }
                        }
                    }
                    // All streams are event-driven. Wait for the first event; bounded wait
                    // also services other clients and idle/no-packet process loopback.
                    if let Some(c) = clients.values().next() {
                        if unsafe { WaitForSingleObject(c._event.0, 5) } == WAIT_FAILED {
                            return Err(BackendError::Os(
                                "Windows could not wait for process audio.".into(),
                            ));
                        }
                    } else {
                        thread::sleep(Duration::from_millis(5));
                    }
                    for (index, client) in clients.values_mut().enumerate() {
                        client.drain(&mut timeline, s, index == 0)?;
                    }
                    if !excluded.is_empty() {
                        guard_capture_trees(
                            &clients.keys().map(|&(pid, _)| pid).collect::<Vec<_>>(),
                            &excluded,
                        )?;
                    }
                    timeline.flush(&queue, s);
                }
                Ok(())
            },
        )?;
        Ok(Self {
            worker,
            ring,
            release: None,
            format: Format::DEFAULT,
        })
    }
    pub(crate) fn set_release(&mut self, release: Box<dyn FnOnce() + Send>) {
        self.release = Some(release);
    }
    pub fn diagnostics(&self) -> StreamDiagnostics {
        self.worker.shared.diagnostics()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.worker.shared.stop.store(true, Relaxed);
        if let Some(t) = self.worker.thread.take() {
            bounded_join(t);
        }
        if let Some(release) = self.release.take() {
            release();
        }
    }
}
impl CaptureStream for Capture {
    fn format(&self) -> Format {
        self.format
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        if self.worker.shared.ended.load(Relaxed) {
            return 0;
        }
        let got = self.ring.pop(out);
        if self.worker.shared.ended.load(Relaxed) {
            out[..got].fill(0.0);
            return 0;
        }
        got
    }
    fn stats(&self) -> CaptureStats {
        CaptureStats {
            frames_captured: self.worker.shared.frames.load(Relaxed),
            overrun_frames: self.worker.shared.losses.load(Relaxed),
            glitches: self.worker.shared.glitches.load(Relaxed),
        }
    }
}
// Rebase the clock mapping on each packet without moving any samples. A slow
// sample/QPC phase change is drift; only a sudden change in phase is a gap.
#[derive(Default)]
struct PacketClock {
    next: Option<i128>,
    offset: i128,
}
impl PacketClock {
    fn start(&mut self, timed: i128, frames: u32) -> (i128, bool) {
        let mapped = timed + self.offset;
        let (first, gap) = match self.next {
            Some(next) if (next - mapped).abs() <= 480 => {
                self.offset = next - timed;
                (next, false)
            }
            Some(_) => (mapped, true),
            None => (mapped, false),
        };
        self.next = Some(first + frames as i128);
        (first, gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_tap_handoff_transfers_unique_ownership() {
        use std::sync::atomic::AtomicUsize;
        struct Dropped(Arc<AtomicUsize>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.fetch_add(1, Relaxed);
            }
        }
        let destroyed = Arc::new(AtomicUsize::new(0));
        let called = Arc::new(AtomicUsize::new(0));
        let slot = Arc::new(TapSlot::default());
        for _ in 0..2 {
            let guard = Dropped(destroyed.clone());
            let called = called.clone();
            slot.put(Box::new(move |samples| {
                let _ = &guard;
                called.fetch_add(samples.len(), Relaxed);
            }));
        }
        assert_eq!(destroyed.load(Relaxed), 1);
        let consumer = slot.clone();
        std::thread::spawn(move || {
            let mut callback = consumer.take().unwrap();
            callback(&[0.; 8]);
        })
        .join()
        .unwrap();
        assert!(slot.take().is_none());
        assert_eq!(called.load(Relaxed), 8);
        assert_eq!(destroyed.load(Relaxed), 2);
    }
    #[cfg(feature = "test-support")]
    #[test]
    fn steam_test_boundary_suppresses_over_level_and_nonfinite_buffers() {
        let mut dst = [1.0; 2];
        for src in [[0.00011, 0.0], [f32::NAN, 0.0], [f32::INFINITY, 0.0]] {
            assert_ne!(prepare_test_buffer(&src, &mut dst), 0);
            assert_eq!(dst, [0.0, 0.0]);
        }
        let quiet = [511.0 / 8_388_608.0, -512.0 / 8_388_608.0];
        assert_eq!(prepare_test_buffer(&quiet, &mut dst), 0);
        assert_eq!(dst, quiet);
    }
    #[test]
    fn digital_silence_zeroes_even_nonfinite_samples_at_device_boundary() {
        let src = [0.8, -0.9, f32::NAN, f32::INFINITY];
        let mut dst = [1.0; 4];
        let flags = prepare_device_buffer(Audibility::DigitalSilence, &src, &mut dst);
        assert!(dst.iter().all(|x| x.to_bits() == 0));
        assert_eq!(flags, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
    }
    #[test]
    fn process_tree_detection_handles_missing_and_cyclic_entries() {
        let tree = BTreeMap::from([(1, 0), (2, 1), (3, 2), (4, 5), (5, 4)]);
        assert!(descendant(3, 1, &tree));
        assert!(!descendant(1, 3, &tree));
        assert!(!descendant(4, 1, &tree));
    }
    #[test]
    fn private_tree_member_or_unknown_child_stops_capture() {
        let root = normalize_app(r"c:\chat\chat.exe");
        let private = normalize_app(r"c:\discord\app-1.0.9248\discord.exe");
        let tree = BTreeMap::from([(10, 0), (11, 10), (20, 0)]);
        let ids = BTreeMap::from([
            (10, root.clone()),
            (11, private.clone()),
            (20, private.clone()),
        ]);
        assert!(validate_exclusions(
            &[10],
            &tree,
            &ids,
            &BTreeSet::from([11, 20]),
            std::slice::from_ref(&private),
            99
        )
        .is_err());
        // Private outside the captured tree does not affect it.
        let tree = BTreeMap::from([(10, 0), (20, 0)]);
        assert!(validate_exclusions(
            &[10],
            &tree,
            &ids,
            &BTreeSet::from([20]),
            std::slice::from_ref(&private),
            99
        )
        .is_ok());
        // A new quiet child with no readable identity fails closed too.
        let tree = BTreeMap::from([(10, 0), (12, 10), (20, 0)]);
        assert!(
            validate_exclusions(&[10], &tree, &ids, &BTreeSet::from([20]), &[private], 99).is_err()
        );
        assert!(capture_plan(&CaptureTarget::EverythingExcept(vec![]), &[root]).is_err());
    }
    #[test]
    fn asynchronous_failures_keep_the_affected_stream_identity() {
        let app = AppId("app".into());
        let output = OutputId("output".into());
        for (scope, expected) in [
            (
                CaptureOrOutput::Capture(CaptureTarget::App(app.clone())),
                BackendError::App(app, "failed".into()),
            ),
            (
                CaptureOrOutput::Output(output.clone()),
                BackendError::Output(output, "failed".into()),
            ),
        ] {
            let errors = Errors::default();
            let worker = launch("scope-test", errors.clone(), scope, |s, ready| {
                s.started.store(true, Relaxed);
                ready.send(Ok(())).unwrap();
                Err(BackendError::Os("failed".into()))
            })
            .unwrap();
            drop(worker);
            assert_eq!(*errors.lock().unwrap(), vec![expected]);
        }
    }
    #[test]
    fn stopped_capture_does_not_deliver_queued_audio() {
        let shared = Arc::new(Shared::default());
        shared.ended.store(true, Relaxed);
        let ring = Arc::new(Ring::new(2, 2));
        ring.push(&[0.25, -0.5]);
        let mut capture = Capture {
            worker: Worker {
                shared,
                thread: None,
            },
            ring,
            release: None,
            format: Format::DEFAULT,
        };
        let mut dst = [0.0; 2];
        assert_eq!(capture.read(&mut dst), 0);
        assert_eq!(dst, [0.0; 2]);
    }
    #[test]
    fn qpc_jitter_preserves_packet_order_and_large_gaps_are_reported() {
        let mut clock = PacketClock::default();
        assert_eq!(clock.start(100, 480), (100, false));
        assert_eq!(clock.start(581, 480), (580, false));
        assert_eq!(clock.start(1059, 480), (1060, false));
        assert_eq!(clock.start(3940, 480), (3941, true));
    }
    #[test]
    fn twenty_ppm_for_six_hours_has_no_sample_jumps_in_either_direction() {
        for ppm in [-20_i128, 20] {
            let mut clock = PacketClock::default();
            let mut timeline = Timeline::new(0, Instant::now());
            for packet in 0..6 * 60 * 60 * 100_i128 {
                let sample = packet * 480;
                let qpc = sample * (1_000_000 + ppm) / 1_000_000;
                let (first, gap) = clock.start(qpc, 480);
                assert!(!gap, "ppm={ppm}, packet={packet}");
                assert_eq!(first, sample);
                timeline.clock_offset = clock.offset;
                // Rebased pacing follows sample time too: the alignment buffer
                // cannot slowly drain/fill as it would with a fixed wall clock.
                assert_eq!(qpc + timeline.clock_offset, sample);
            }
            let next = clock.next.unwrap();
            let timed = next * (1_000_000 + ppm) / 1_000_000 + 2400;
            let (first, gap) = clock.start(timed, 480);
            assert!(gap);
            assert!((first - next - 2400).abs() <= 1);
        }
    }
    #[test]
    fn stalled_worker_drop_has_a_short_deadline() {
        let (release, wait) = mpsc::channel();
        let thread = thread::spawn(move || {
            let _ = wait.recv();
        });
        let before = Instant::now();
        drop(Worker {
            shared: Arc::new(Shared::default()),
            thread: Some(thread),
        });
        assert!(before.elapsed() < Duration::from_millis(250));
        release.send(()).unwrap();
    }
    #[test]
    fn idle_capture_emits_paced_silence_before_any_packet() {
        let mut timeline = Timeline::start().unwrap();
        let start = timeline.origin.1;
        let state = Shared::default();
        let ring = Ring::new(2048, 2);
        let mut out = [1.0; 4096];
        let mut delivered = 0;
        // Deterministically exercise three seconds, beyond route health's 2 s grace.
        for ms in (5..=3000).step_by(5) {
            timeline.flush_at(start + Duration::from_millis(ms), &ring, &state);
            let got = ring.pop(&mut out);
            assert!(out[..got].iter().all(|s| s.to_bits() == 0));
            delivered += got / 2;
            assert_eq!(delivered as u64, ms.saturating_sub(30) * 48);
        }
        assert_eq!(delivered, 142_560);
        assert_eq!(state.frames.load(Relaxed), 142_560);
        assert_eq!(state.losses.load(Relaxed), 0);
        assert_eq!(state.glitches.load(Relaxed), 0);
    }
    #[test]
    fn delayed_first_packet_follows_startup_silence_without_resetting_time() {
        let timestamp = 10_000_000;
        let start = Instant::now();
        let mut timeline = Timeline::new(timestamp, start);
        let state = Shared::default();
        let ring = Ring::new(2048, 2);
        let mut out = [1.0; 4096];
        for ms in (5..=3000).step_by(5) {
            timeline.flush_at(start + Duration::from_millis(ms), &ring, &state);
            ring.pop(&mut out);
        }
        let samples = vec![511.0 / 8_388_608.0; 960];
        let mut clock = PacketClock::default();
        let timed = timeline.frame_at(timestamp + 30_000_000);
        assert_eq!(timed, 144_000);
        let (first, gap) = clock.start(timed, 480);
        assert!(!gap);
        timeline.clock_offset = clock.offset;
        timeline.add_at(first, &samples, &state);
        timeline.flush_at(start + Duration::from_millis(3040), &ring, &state);
        assert_eq!(ring.pop(&mut out), 3840);
        assert!(out[..2880].iter().all(|s| s.to_bits() == 0));
        assert_eq!(out[2880..3840], samples);
        // Pausing again keeps the same healthy timeline, with silence after audio.
        timeline.flush_at(start + Duration::from_millis(3050), &ring, &state);
        assert_eq!(ring.pop(&mut out), 960);
        assert!(out[..960].iter().all(|s| s.to_bits() == 0));
        assert_eq!(state.losses.load(Relaxed), 0);
        assert_eq!(state.glitches.load(Relaxed), 0);
    }
    #[test]
    fn timeline_mixes_only_overlapping_frames_and_counts_late_samples() {
        let mut t = Timeline::new(0, Instant::now());
        let state = Shared::default();
        t.add_at(0, &[0.25, -0.5, 0.75, 0.125], &state);
        t.add_at(1, &[0.125, 0.25, 0.5, -0.25], &state);
        assert_eq!(&t.samples[..6], &[0.25, -0.5, 0.875, 0.375, 0.5, -0.25]);
        t.cursor = 2;
        t.add_at(1, &[0.5, 0.5], &state);
        assert_eq!(state.losses.load(Relaxed), 1);
    }
}
