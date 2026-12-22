//! A silent timer-paced backend. It never opens an OS audio device.
use audio_types::*;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Mutex,
    },
    time::Instant,
};

#[derive(Clone, Copy, Debug)]
pub struct NullConfig {
    pub format: Format,
    pub clock_error_ppm: f64,
    pub buffer_ms: u32,
}
impl Default for NullConfig {
    fn default() -> Self {
        Self {
            format: Format::DEFAULT,
            clock_error_ppm: 0.0,
            buffer_ms: 20,
        }
    }
}
pub struct NullBackend {
    config: NullConfig,
    muted: AtomicBool,
    volume: AtomicU32,
}
impl Default for NullBackend {
    fn default() -> Self {
        Self::new(NullConfig::default()).unwrap()
    }
}
impl NullBackend {
    pub fn new(config: NullConfig) -> Result<Self, BackendError> {
        if config.format.sample_rate == 0
            || config.format.channels == 0
            || !config.clock_error_ppm.is_finite()
            || config.clock_error_ppm.abs() > 10000.0
            || config.buffer_ms == 0
        {
            return Err(BackendError::FormatUnsupported(config.format));
        }
        Ok(Self {
            config,
            muted: AtomicBool::new(false),
            volume: AtomicU32::new(1.0f32.to_bits()),
        })
    }
    pub fn output_id() -> OutputId {
        OutputId("null:timer".into())
    }
    pub fn app_id() -> AppId {
        AppId("null:source".into())
    }
}
struct RenderState {
    played: u64,
    queued: u64,
    underruns: u64,
    starved: bool,
    silent_prefix: u64,
    instrument: Option<(DeviceTap, VecDeque<f32>)>,
}
struct NullRender {
    format: Format,
    started: Instant,
    rate: f64,
    capacity: u64,
    state: Mutex<RenderState>,
    audibility: Audibility,
}
impl NullRender {
    fn update(&self) -> std::sync::MutexGuard<'_, RenderState> {
        let mut s = self.state.lock().unwrap();
        let played = (self.started.elapsed().as_secs_f64() * self.rate) as u64;
        let consumed = played.saturating_sub(s.played);
        if consumed > s.queued && !s.starved {
            s.underruns += 1;
            s.starved = true;
        }
        // Mirror actual timer consumption, not the submitter's writes. Only
        // instrumented proofs retain samples; normal null sinks discard them.
        let count = consumed.min(s.queued) as usize * self.format.channels as usize;
        if let Some((tap, pending)) = &mut s.instrument {
            let (a, b) = pending.as_slices();
            if count > 0 {
                tap(&a[..count.min(a.len())]);
                if count > a.len() {
                    tap(&b[..count - a.len()]);
                }
                pending.drain(..count);
            }
        }
        s.silent_prefix = s.silent_prefix.saturating_sub(consumed);
        s.queued = s.queued.saturating_sub(consumed);
        s.played = played;
        s
    }
}
impl RenderStream for NullRender {
    fn format(&self) -> Format {
        self.format
    }
    fn set_device_tap(&mut self, tap: DeviceTap) -> bool {
        let mut s = self.update();
        // The verifier attaches after the silent prefill. Refuse to invent
        // a prefill for any other already queued samples.
        if s.instrument.is_some() || s.queued != s.silent_prefix {
            return false;
        }
        let ch = self.format.channels as usize;
        let mut pending = VecDeque::with_capacity(self.capacity as usize * ch);
        pending.resize(s.queued as usize * ch, 0.);
        s.instrument = Some((tap, pending));
        true
    }
    fn writable(&self) -> usize {
        ((self.capacity - self.update().queued) * self.format.channels as u64) as usize
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        let ch = self.format.channels as usize;
        let mut s = self.update();
        let frames = (samples.len() / ch).min((self.capacity - s.queued) as usize);
        // The null sink discards both Audible and DigitalSilence data. No device exists.
        let _ = self.audibility;
        if let Some((_, pending)) = &mut s.instrument {
            pending.extend(&samples[..frames * ch]);
        } else if s.queued == s.silent_prefix && samples[..frames * ch].iter().all(|x| *x == 0.) {
            s.silent_prefix += frames as u64;
        }
        s.queued += frames as u64;
        if frames > 0 {
            s.starved = false;
        }
        frames * ch
    }
    fn frames_played(&self) -> u64 {
        self.update().played
    }
    fn underruns(&self) -> u64 {
        self.update().underruns
    }
    fn latency_frames(&self) -> u32 {
        // The media engine already measures software queue depth separately.
        // A timer has no additional DAC, driver or hardware delay.
        0
    }
}
struct NullCapture {
    format: Format,
    started: Instant,
    rate: f64,
    read: u64,
    overrun: u64,
    capacity: u64,
}
impl CaptureStream for NullCapture {
    fn format(&self) -> Format {
        self.format
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        let produced = (self.started.elapsed().as_secs_f64() * self.rate) as u64;
        let available = produced.saturating_sub(self.read);
        if available > self.capacity {
            self.overrun += available - self.capacity;
            self.read += available - self.capacity;
        }
        let frames = produced
            .saturating_sub(self.read)
            .min((out.len() / self.format.channels as usize) as u64);
        let n = frames as usize * self.format.channels as usize;
        out[..n].fill(0.0);
        self.read += frames;
        n
    }
    fn stats(&self) -> CaptureStats {
        CaptureStats {
            frames_captured: self.read,
            overrun_frames: self.overrun,
            glitches: 0,
        }
    }
}
impl Backend for NullBackend {
    fn app_output(&self, _app: &AppId) -> Result<Option<AppOutput>, BackendError> {
        Ok(Some(AppOutput {
            output: Self::output_id(),
            follows_default: true,
        }))
    }
    fn list_apps(&self) -> Result<Vec<AppInfo>, BackendError> {
        Ok(vec![AppInfo {
            id: Self::app_id(),
            display_name: "Silent timer source".into(),
            pids: vec![],
            is_playing: true,
        }])
    }
    fn list_outputs(&self) -> Result<Vec<OutputInfo>, BackendError> {
        Ok(vec![OutputInfo {
            id: Self::output_id(),
            display_name: "Silent timer output".into(),
            is_default: true,
            is_virtual: true,
            sample_rate: self.config.format.sample_rate,
            channels: 2,
        }])
    }
    fn list_inputs(&self) -> Result<Vec<InputInfo>, BackendError> {
        Ok(vec![InputInfo {
            id: InputId("null:input".into()),
            display_name: "Silent mono input".into(),
            is_default: true,
            sample_rate: self.config.format.sample_rate,
            channels: 1,
        }])
    }
    fn capture_input(
        &self,
        input: &InputId,
        _low_latency: bool,
    ) -> Result<(Box<dyn CaptureStream>, Option<f64>), BackendError> {
        if input.0 != "null:input" {
            return Err(BackendError::Os("The silent input is unavailable.".into()));
        }
        let rate = self.config.format.sample_rate;
        Ok((
            Box::new(NullCapture {
                format: Format {
                    sample_rate: rate,
                    channels: 1,
                },
                started: Instant::now(),
                rate: rate as f64 * (1.0 + self.config.clock_error_ppm / 1e6),
                read: 0,
                overrun: 0,
                capacity: rate as u64,
            }),
            Some(0.),
        ))
    }
    fn capture_permission(&self) -> Permission {
        Permission::NotNeeded
    }
    fn capture(
        &self,
        target: &CaptureTarget,
        _: &CaptureOptions,
    ) -> Result<Box<dyn CaptureStream>, BackendError> {
        if let CaptureTarget::App(id) = target {
            if *id != Self::app_id() {
                return Err(BackendError::AppNotFound(id.clone()));
            }
        }
        Ok(Box::new(NullCapture {
            format: self.config.format,
            started: Instant::now(),
            rate: self.config.format.sample_rate as f64 * (1.0 + self.config.clock_error_ppm / 1e6),
            read: 0,
            overrun: 0,
            capacity: self.config.format.sample_rate as u64,
        }))
    }
    fn open_output(
        &self,
        output: &OutputId,
        format: Format,
        audibility: Audibility,
    ) -> Result<Box<dyn RenderStream>, BackendError> {
        if *output != Self::output_id() {
            return Err(BackendError::OutputNotFound(output.clone()));
        }
        if format != self.config.format {
            return Err(BackendError::FormatUnsupported(format));
        }
        Ok(Box::new(NullRender {
            format,
            started: Instant::now(),
            rate: format.sample_rate as f64 * (1.0 + self.config.clock_error_ppm / 1e6),
            capacity: (format.sample_rate as u64 * self.config.buffer_ms as u64 / 1000).max(1),
            state: Mutex::new(RenderState {
                played: 0,
                queued: 0,
                underruns: 0,
                starved: true,
                silent_prefix: 0,
                instrument: None,
            }),
            audibility,
        }))
    }
    fn set_app_muted(&self, app: &AppId, muted: bool) -> Result<(), BackendError> {
        if *app != Self::app_id() {
            return Err(BackendError::AppNotFound(app.clone()));
        }
        self.muted.store(muted, Ordering::Relaxed);
        Ok(())
    }
    fn set_app_volume(&self, app: &AppId, volume: f32) -> Result<(), BackendError> {
        if *app != Self::app_id() {
            return Err(BackendError::AppNotFound(app.clone()));
        }
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(BackendError::Os(
                "volume must be between zero and one".into(),
            ));
        }
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        Ok(())
    }
    fn subscribe(&self, _: Box<dyn Fn(BackendEvent) + Send + Sync>) {}
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timer_consumes_whole_frames_and_counts_starvation() {
        let b = NullBackend::new(NullConfig {
            format: Format {
                sample_rate: 48000,
                channels: 2,
            },
            clock_error_ppm: 200.0,
            buffer_ms: 5,
        })
        .unwrap();
        let mut r = b
            .open_output(
                &NullBackend::output_id(),
                b.config.format,
                Audibility::DigitalSilence,
            )
            .unwrap();
        let observed = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = observed.clone();
        assert!(r.set_device_tap(Box::new(move |v| sink.lock().unwrap().extend_from_slice(v))));
        assert_eq!(r.write(&[0.125; 481]), 480);
        assert_eq!(r.latency_frames(), 0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(r.frames_played() >= 1000);
        assert_eq!(r.underruns(), 1);
        assert_eq!(r.writable(), 480);
        assert_eq!(*observed.lock().unwrap(), vec![0.125; 480]);
    }
}
