//! The frozen contract shared by the engine, the backends and the daemon.
//! Lead-owned: workers propose changes in their decisions file and do not edit it.

use std::fmt;

/// Stream format. Samples are always interleaved `f32` in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: u16,
}

impl Format {
    pub const DEFAULT: Format = Format {
        sample_rate: 48_000,
        channels: 2,
    };
}

/// Stable app identity: bundle id on macOS, lowercase executable path on Windows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AppId(pub String);

/// Stable output identity: Core Audio device UID on macOS, WASAPI endpoint id on Windows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OutputId(pub String);

/// The native UID of an input endpoint, not an app, output, or "follow default".
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputInfo {
    pub id: InputId,
    pub display_name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub id: AppId,
    pub display_name: String,
    pub pids: Vec<u32>,
    /// True when the app is producing audio right now.
    pub is_playing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub id: OutputId,
    pub display_name: String,
    pub is_default: bool,
    /// True for virtual endpoints with no physical speaker (BlackHole, Steam Streaming Speakers).
    pub is_virtual: bool,
    pub sample_rate: u32,
    /// Native output channel count.
    pub channels: u16,
}

/// An OS audio process currently running output. Observation never changes its routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputProcess {
    pub pid: u32,
    pub app: AppId,
    pub display_name: String,
}

/// The app's output before the router acquires capture ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppOutput {
    pub output: OutputId,
    pub follows_default: bool,
}

/// What to capture. Our own process is always excluded by the backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    App(AppId),
    EverythingExcept(Vec<AppId>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Silence the target on this machine while capturing, so it isn't heard twice.
    pub mute_locally: bool,
    /// Apps that must never enter this capture, including through child processes.
    pub exclude: Vec<AppId>,
}

/// Whether real samples reach the device. Every test uses `DigitalSilence`: the device runs
/// and its clock and underruns are real, but only zeros are written to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audibility {
    Audible,
    DigitalSilence,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureStats {
    pub frames_captured: u64,
    /// Frames lost because the consumer fell behind.
    pub overrun_frames: u64,
    /// Discontinuities reported by the OS.
    pub glitches: u64,
}

/// A running capture. `read` never blocks and is safe to call from a realtime-adjacent thread.
pub trait CaptureStream: Send {
    fn format(&self) -> Format;
    /// Copies up to `out.len()` interleaved samples; returns the number of samples copied.
    fn read(&mut self, out: &mut [f32]) -> usize;
    fn stats(&self) -> CaptureStats;
}

/// A running output. `write` never blocks.
pub trait RenderStream: Send {
    fn format(&self) -> Format;
    /// Samples (not frames) that `write` can accept right now.
    fn writable(&self) -> usize;
    /// Queues samples; returns the number accepted.
    fn write(&mut self, samples: &[f32]) -> usize;
    /// Frames the device has consumed since open. This is the device clock, used to measure drift.
    fn frames_played(&self) -> u64;
    /// Times the device ran out of samples while playing.
    fn underruns(&self) -> u64;
    /// Device and OS output latency, in frames, as well as the backend can report it.
    fn latency_frames(&self) -> u32;
    /// Test instrument: sees exactly what would reach the device, on the audio thread, immediately
    /// before the samples are written or zeroed by `Audibility::DigitalSilence`. It must not block.
    /// Returns false if this backend doesn't support it.
    fn set_device_tap(&mut self, _tap: DeviceTap) -> bool {
        false
    }
}

/// See [`RenderStream::set_device_tap`].
pub type DeviceTap = Box<dyn FnMut(&[f32]) + Send>;

/// A one-shot, speakerless destination. Its owner is an explicit local reader,
/// not an OS device. Either end clears live on close; write must never block.
pub struct InputFeedSink {
    pub output: OutputInfo,
    pub live: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub write: DeviceTap,
}

/// Whether the OS will let us capture. Checking this must never show a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Permission {
    NotNeeded,
    Granted,
    /// Not granted. The string says in plain words what the user must do.
    Missing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    AppsChanged,
    OutputsChanged,
    DefaultOutputChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendError {
    /// Information about continued playback, not a stream failure.
    Notice(String),
    /// An asynchronous failure limited to one captured app.
    App(AppId, String),
    /// An asynchronous failure limited to one render output.
    Output(OutputId, String),
    PermissionMissing(String),
    AppNotFound(AppId),
    OutputNotFound(OutputId),
    FormatUnsupported(Format),
    /// An OS failure, in words suitable for showing to the user.
    Os(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::Notice(why) => write!(f, "{why}"),
            BackendError::App(app, why) => write!(f, "{}: {why}", app.0),
            BackendError::Output(output, why) => write!(f, "{}: {why}", output.0),
            BackendError::PermissionMissing(why) => write!(f, "permission missing: {why}"),
            BackendError::AppNotFound(app) => write!(f, "app not found: {}", app.0),
            BackendError::OutputNotFound(out) => write!(f, "output not found: {}", out.0),
            BackendError::FormatUnsupported(fmt_) => {
                write!(
                    f,
                    "format not supported: {} Hz, {} channels",
                    fmt_.sample_rate, fmt_.channels
                )
            }
            BackendError::Os(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// One machine's audio system. Implemented by backend-windows, backend-mac and backend-null.
pub trait Backend: Send + Sync {
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError>;
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError>;
    /// Inventory only: no microphone access, session activation, or permission prompt.
    fn list_inputs(&self) -> Result<Vec<InputInfo>, BackendError> {
        Ok(vec![])
    }
    /// Explicit input routes only. Never enter the app mixer, loopback or mute path.
    /// The optional latency is the device's reported capture latency in milliseconds.
    fn capture_input(
        &self,
        _input: &InputId,
        _low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        Err(BackendError::Os("This audio input is unavailable.".into()))
    }
    fn offer_input_feed(&self, _feed: InputFeedSink) -> Result<(), BackendError> {
        Err(BackendError::Os(
            "Audio input feeds are unavailable.".into(),
        ))
    }
    fn input_feed_live(&self, _id: &str) -> bool {
        false
    }
    fn capture_permission(&self) -> Permission;
    fn output_processes(&self, excluding: &[AppId]) -> Result<Vec<OutputProcess>, BackendError> {
        Ok(self
            .list_apps()?
            .into_iter()
            .filter(|a| a.is_playing && !excluding.contains(&a.id))
            .flat_map(|a| {
                a.pids.into_iter().map(move |pid| OutputProcess {
                    pid,
                    app: a.id.clone(),
                    display_name: a.display_name.clone(),
                })
            })
            .collect())
    }
    /// Read-only process observation. No mute, route override, mixer lease or prompt.
    fn observe_process(&self, _pid: u32) -> Result<Box<dyn CaptureStream>, BackendError> {
        Err(BackendError::Os(
            "Read-only process observation is unavailable.".into(),
        ))
    }
    /// Read-only; unknown must remain unknown rather than guessing the default.
    fn app_output(&self, _app: &AppId) -> Result<Option<AppOutput>, BackendError> {
        Ok(None)
    }
    /// Requests capture access only after an explicit user action. The default never prompts.
    fn request_capture_permission(&self) -> Permission {
        self.capture_permission()
    }
    fn capture(
        &self,
        target: &CaptureTarget,
        options: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError>;
    /// Opens an output. Must honor `audibility` at the last step before the device.
    fn open_output(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError>;
    /// Mutes or restores one app on this machine without touching anything else.
    fn set_app_muted(&self, app: &AppId, muted: bool) -> Result<(), BackendError>;
    /// Sets one app's volume on this machine, from 0.0 to 1.0.
    fn set_app_volume(&self, app: &AppId, volume: f32) -> Result<(), BackendError>;
    /// Registers a callback for changes. It may be called from any thread.
    fn subscribe(&self, callback: Box<dyn Fn(BackendEvent) + Send + Sync>);
    /// Drains failures that happened after startup, in plain words, so the daemon can fall back.
    fn take_errors(&self) -> Vec<BackendError> {
        Vec::new()
    }
}
