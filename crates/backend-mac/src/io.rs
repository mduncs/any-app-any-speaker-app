use crate::{device_tap::TapSlot, hal, queue::Queue, render};
use audio_types::{
    Audibility, BackendError, CaptureStats, CaptureStream, DeviceTap, Format, OutputId,
    RenderStream,
};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{
            AtomicBool, AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
        Arc, Mutex,
    },
    time::Instant,
};

pub(crate) struct State {
    pub queue: Queue,
    pub meter: Arc<crate::meters::Levels>,
    pub format: Format,
    capture: bool,
    audibility: Audibility,
    mute_gate: Arc<AtomicBool>,
    device_tap: Arc<TapSlot>,
    frames: AtomicU64,
    captured: AtomicU64,
    layout_faults: AtomicU64,
    underruns: AtomicU64,
    glitches: AtomicU64,
    first_write: AtomicBool,
    format_changed: AtomicBool,
    observed_rate: AtomicU32,
    observed_channels: AtomicU32,
    last_sample_end: AtomicU64,
    previous_period_known: AtomicBool,
    device: u32,
    lost: AtomicU64,
}
impl State {
    fn new(format: Format, capture: bool, audibility: Audibility) -> Self {
        Self {
            queue: Queue::new(format.sample_rate as usize / 2 * format.channels as usize),
            meter: Arc::new(crate::meters::Levels::default()),
            format,
            capture,
            audibility,
            mute_gate: Arc::new(AtomicBool::new(false)),
            device_tap: Arc::new(TapSlot::default()),
            frames: AtomicU64::new(0),
            captured: AtomicU64::new(0),
            layout_faults: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            glitches: AtomicU64::new(0),
            first_write: AtomicBool::new(false),
            format_changed: AtomicBool::new(false),
            observed_rate: AtomicU32::new(format.sample_rate),
            observed_channels: AtomicU32::new(format.channels as u32),
            last_sample_end: AtomicU64::new(f64::NAN.to_bits()),
            previous_period_known: AtomicBool::new(false),
            device: 0,
            lost: AtomicU64::new(0),
        }
    }
}
// The boxed Arc address stays stable until the IOProc has been unregistered.
pub(crate) struct Io {
    device: u32,
    proc: AudioDeviceIOProcID,
    #[allow(clippy::redundant_allocation)] // IOProc stores the stable address of this Arc slot.
    context: Option<Box<Arc<State>>>,
    pub state: Arc<State>,
    latency: u32,
    listeners: Vec<(u32, AudioObjectPropertyAddress)>,
    started: Instant,
    health: Mutex<crate::health::OutputHealth>,
    reported_stall: AtomicBool,
    output_errors: Option<(OutputId, Arc<Mutex<VecDeque<BackendError>>>)>,
    pub(crate) private_device: Option<crate::tap::Tap>,
}
unsafe impl Send for Io {}
impl Io {
    pub fn start(
        device: u32,
        format: Format,
        capture: bool,
        audibility: Audibility,
    ) -> Result<Self, BackendError> {
        Self::start_with_mute_gate(
            device,
            format,
            capture,
            audibility,
            Arc::new(AtomicBool::new(false)),
            Arc::new(TapSlot::default()),
        )
    }
    pub(crate) fn start_with_mute_gate(
        device: u32,
        format: Format,
        capture: bool,
        audibility: Audibility,
        gate: Arc<AtomicBool>,
        tap: Arc<TapSlot>,
    ) -> Result<Self, BackendError> {
        crate::events::prepare_notifications()?;
        let mut initial = State::new(format, capture, audibility);
        initial.device = device;
        initial.mute_gate = gate;
        initial.device_tap = tap;
        let state = Arc::new(initial);
        let mut io = Self {
            device,
            proc: None,
            context: Some(Box::new(state.clone())),
            state,
            latency: 0,
            listeners: Vec::new(),
            started: Instant::now(),
            health: Mutex::new(crate::health::OutputHealth::default()),
            reported_stall: AtomicBool::new(false),
            output_errors: None,
            private_device: None,
        };
        let scope = if capture {
            kAudioObjectPropertyScopeInput
        } else {
            kAudioObjectPropertyScopeOutput
        };
        io.latency = hal::device_latency_frames(device, scope);
        let context = &mut **io.context.as_mut().unwrap() as *mut Arc<State>;
        unsafe {
            hal::check(
                AudioDeviceCreateIOProcID(
                    device,
                    Some(callback),
                    context.cast(),
                    NonNull::from(&mut io.proc),
                ),
                "create the audio callback",
            )?;
            if io.proc.is_none() {
                return Err(BackendError::Os(
                    "Core Audio returned no audio callback registration.".into(),
                ));
            }
            // HAL IOProcs otherwise activate both directions of duplex devices. Disable
            // every opposite-direction stream before Start, including BlackHole inputs.
            io.disable_direction(if capture {
                kAudioObjectPropertyScopeOutput
            } else {
                kAudioObjectPropertyScopeInput
            })?;
            let mut watched = vec![(
                device,
                hal::address(
                    kAudioDevicePropertyNominalSampleRate,
                    kAudioObjectPropertyScopeGlobal,
                ),
            )];
            if !capture {
                for selector in [
                    kAudioDevicePropertyStreams,
                    kAudioDevicePropertyStreamConfiguration,
                ] {
                    watched.push((device, hal::address(selector, scope)));
                }
            }
            for stream in hal::ids(device, kAudioDevicePropertyStreams, scope)? {
                watched.push((
                    stream,
                    hal::address(
                        kAudioStreamPropertyVirtualFormat,
                        kAudioObjectPropertyScopeGlobal,
                    ),
                ));
            }
            for (object, address) in watched {
                hal::check(
                    AudioObjectAddPropertyListener(
                        object,
                        NonNull::from(&address),
                        Some(format_changed),
                        context.cast(),
                    ),
                    "watch the audio format",
                )?;
                io.listeners.push((object, address));
            }
            hal::check(AudioDeviceStart(device, io.proc), "start the audio device")?;
        }
        Ok(io)
    }
    unsafe fn disable_direction(&self, scope: u32) -> Result<(), BackendError> {
        let streams = hal::ids(self.device, kAudioDevicePropertyStreams, scope)?;
        if streams.is_empty() {
            return Ok(());
        }
        // Variable-length AudioHardwareIOProcStreamUsage, aligned for its pointer field.
        let bytes = std::mem::size_of::<AudioHardwareIOProcStreamUsage>() + (streams.len() - 1) * 4;
        let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        let usage = storage
            .as_mut_ptr()
            .cast::<AudioHardwareIOProcStreamUsage>();
        (*usage).mIOProc = NonNull::new(self.proc.unwrap() as *const () as *mut c_void).unwrap();
        (*usage).mNumberStreams = streams.len() as u32;
        hal::check(
            AudioObjectSetPropertyData(
                self.device,
                NonNull::from(&hal::address(kAudioDevicePropertyIOProcStreamUsage, scope)),
                0,
                std::ptr::null(),
                bytes as u32,
                NonNull::new(usage).unwrap().cast(),
            ),
            "disable unused audio streams",
        )
    }
    pub(crate) fn format_changed(&self) -> bool {
        self.state.format_changed.load(Acquire)
    }
    pub(crate) fn period_frames(&self) -> u32 {
        hal::scalar(self.device, kAudioDevicePropertyBufferFrameSize)
            .unwrap_or(self.state.format.sample_rate / 100)
    }
    pub(crate) fn add_device_latency(&mut self, frames: u32) {
        self.latency = self.latency.saturating_add(frames);
    }
    pub(crate) fn layout_faults(&self) -> u64 {
        self.state.layout_faults.load(Relaxed)
    }
    pub(crate) fn supervise_output(
        &mut self,
        output: OutputId,
        errors: Arc<Mutex<VecDeque<BackendError>>>,
    ) {
        self.output_errors = Some((output, errors));
    }
    pub(crate) fn stalled(&self) -> bool {
        let blocked = self.format_changed()
            || self.layout_faults() != 0
            || self.state.queue.writable() < self.state.format.channels as usize;
        let stalled = self
            .health
            .lock()
            .map(|mut h| h.stalled(self.started.elapsed(), blocked))
            .unwrap_or(true);
        if stalled {
            if !self.reported_stall.swap(true, Relaxed) {
                if let Some((output, errors)) = &self.output_errors {
                    if let Ok(mut errors) = errors.lock() {
                        errors.push_back(BackendError::Output(output.clone(),
                            "The audio output stopped accepting samples. Playback needs to restart.".into()));
                    }
                }
            }
        } else {
            self.reported_stall.store(false, Relaxed);
        }
        stalled
    }
    fn observed_format(&self) -> Format {
        Format {
            sample_rate: self.state.observed_rate.load(Acquire),
            channels: self.state.observed_channels.load(Acquire) as u16,
        }
    }
}
unsafe extern "C-unwind" fn format_changed(
    _object: u32,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    context: *mut c_void,
) -> i32 {
    let state = &**context.cast::<Arc<State>>();
    let scope = if state.capture {
        kAudioObjectPropertyScopeInput
    } else {
        kAudioObjectPropertyScopeOutput
    };
    let current = if state.capture {
        hal::stream_format(state.device, scope)
            .and_then(|a| hal::format(&a))
            .or_else(|_| hal::device_format(state.device, scope))
    } else {
        hal::output_format(state.device)
    };
    let nominal = hal::scalar::<f64>(state.device, kAudioDevicePropertyNominalSampleRate).ok();
    if current.as_ref().is_ok_and(|f| *f == state.format)
        && nominal == Some(state.format.sample_rate as f64)
    {
        return 0;
    }
    let rate = nominal
        .filter(|r| r.is_finite() && *r > 0.0)
        .map(|r| r as u32)
        .unwrap_or(0);
    state.observed_rate.store(rate, Release);
    if let Ok(format) = current {
        state
            .observed_channels
            .store(format.channels as u32, Release);
    }
    // Frozen traits have no stream-error return. Stop accepting/releasing samples and
    // expose the new format; the owner must reopen instead of playing at the wrong rate.
    state.format_changed.store(true, Release);
    0
}
impl Drop for Io {
    fn drop(&mut self) {
        let mut retain_context = false;
        if let Some(context) = self.context.as_mut() {
            let pointer = &mut **context as *mut Arc<State>;
            for (object, address) in self.listeners.drain(..) {
                if unsafe {
                    AudioObjectRemovePropertyListener(
                        object,
                        NonNull::from(&address),
                        Some(format_changed),
                        pointer.cast(),
                    )
                } != 0
                {
                    retain_context = true;
                }
            }
        }
        if self.proc.is_some() {
            unsafe {
                let _ = AudioDeviceStop(self.device, self.proc);
                if AudioDeviceDestroyIOProcID(self.device, self.proc) != 0 {
                    // A driver which refuses to unregister might still call us. Retain
                    // its small context rather than risk a use-after-free on disconnect.
                    retain_context = true;
                }
            }
        }
        if retain_context {
            if let Some(context) = self.context.take() {
                Box::leak(context);
            }
        }
    }
}
unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a [AudioBuffer] {
    let list = list.as_ref();
    std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize)
}
fn layout(buffers: &[AudioBuffer], channels: usize) -> Option<usize> {
    if buffers.is_empty() || buffers.len() > 32 {
        return None;
    }
    let mut total = 0;
    let mut frames = usize::MAX;
    for b in buffers {
        let n = b.mNumberChannels as usize;
        if n == 0
            || n > 32
            || b.mData.is_null()
            || !(b.mDataByteSize as usize).is_multiple_of(4 * n)
        {
            return None;
        }
        total += n;
        let current = b.mDataByteSize as usize / (4 * n);
        if frames != usize::MAX && current != frames {
            return None;
        }
        frames = current;
    }
    if total == channels {
        Some(frames)
    } else {
        None
    }
}
unsafe fn zero(buffers: &[AudioBuffer]) {
    for b in buffers {
        if !b.mData.is_null() {
            std::ptr::write_bytes(b.mData.cast::<u8>(), 0, b.mDataByteSize as usize);
        }
    }
}
unsafe fn process(state: &State, input: &[AudioBuffer], output: &[AudioBuffer]) {
    let frozen = state.format_changed.load(Acquire) || state.layout_faults.load(Relaxed) != 0;
    if state.capture && frozen {
        zero(output);
        return;
    }
    let channels = state.format.channels as usize;
    let selected = if state.capture { input } else { output };
    let Some(frames) = layout(selected, channels) else {
        zero(output);
        state.layout_faults.fetch_add(1, Relaxed);
        return;
    };
    let missing = if state.capture {
        let mut missing = 0;
        if frames > 0 && input.len() == 1 && input[0].mNumberChannels as usize == channels {
            let samples = frames * channels;
            let slice = std::slice::from_raw_parts(input[0].mData.cast::<f32>(), samples);
            let allowed = (state.queue.writable() / channels) * channels;
            let pushed = if allowed > 0 {
                state.queue.push(&slice[..samples.min(allowed)])
            } else {
                0
            };
            missing = (samples - pushed) / channels;
            state.meter.observe(slice, channels);
        } else if frames > 0 {
            let mut scratch = [0.0f32; 512];
            let chunk_frames = (scratch.len() / channels).max(1);
            let mut f = 0;
            while f < frames {
                let n_frames = (frames - f).min(chunk_frames);
                let mut out = 0;
                for i in 0..n_frames {
                    for b in input {
                        let bch = b.mNumberChannels as usize;
                        let src = b.mData.cast::<f32>().add((f + i) * bch);
                        for channel in 0..bch {
                            scratch[out] = *src.add(channel);
                            out += 1;
                        }
                    }
                }
                let batch = &scratch[..out];
                let allowed = (state.queue.writable() / channels) * channels;
                let pushed = if allowed > 0 {
                    state.queue.push(&batch[..out.min(allowed)])
                } else {
                    0
                };
                missing += (out - pushed) / channels;
                state.meter.observe(batch, channels);
                f += n_frames;
            }
        }
        state.captured.fetch_add(frames as u64, Relaxed);
        zero(output);
        missing
    } else {
        render::render(
            &state.queue,
            channels,
            frames,
            frozen,
            &state.mute_gate,
            state.audibility,
            &state.device_tap,
            |offset, samples| {
                // Actual device-side levels: DigitalSilence has already zeroed this block.
                state.meter.observe(samples, channels);
                for (f, frame) in samples.chunks_exact(channels).enumerate() {
                    let mut c = 0;
                    for b in output {
                        for channel in 0..b.mNumberChannels as usize {
                            *b.mData
                                .cast::<f32>()
                                .add((offset + f) * b.mNumberChannels as usize + channel) =
                                frame[c];
                            c += 1;
                        }
                    }
                }
            },
        )
    };
    if missing != 0 {
        if state.capture {
            state.lost.fetch_add(missing as u64, Relaxed);
        } else if state.first_write.load(Acquire) {
            state.underruns.fetch_add(1, Relaxed);
        }
    }
}
unsafe extern "C-unwind" fn callback(
    _device: u32,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    output_time: NonNull<AudioTimeStamp>,
    context: *mut c_void,
) -> i32 {
    let state = &**context.cast::<Arc<State>>();
    let input = buffers(input);
    let output = buffers(output);
    let selected = if state.capture { input } else { output };
    let frames = layout(selected, state.format.channels as usize).unwrap_or(0);
    let time = if state.capture {
        input_time.as_ref()
    } else {
        output_time.as_ref()
    };
    // AudioTimeStampFlags::SampleTimeValid is bit zero in CoreAudioBaseTypes.h.
    let sample = if time.mFlags.0 & 1 != 0 {
        Some(time.mSampleTime)
    } else {
        None
    };
    // Even a malformed callback advances timestamp tracking. Unknown buffer size
    // suppresses only the next gap comparison, so layout errors aren't OS gaps.
    advance_clock(state, frames as u64, sample);
    process(state, input, output);
    0
}
// Timestamp deltas include skipped device cycles; a backwards reset starts a new
// monotonic epoch. Never substitute callback counts for valid device timestamps.
fn advance_clock(state: &State, frames: u64, sample: Option<f64>) {
    let Some(sample) = sample.filter(|s| s.is_finite()) else {
        state.last_sample_end.store(f64::NAN.to_bits(), Relaxed);
        return;
    };
    let previous_period_known = state.previous_period_known.swap(frames != 0, Relaxed);
    let end = sample + frames as f64;
    let previous = f64::from_bits(state.last_sample_end.swap(end.to_bits(), Relaxed));
    let mut elapsed = frames;
    if previous.is_finite() {
        let gap = sample - previous;
        if previous_period_known && gap.abs() > 0.5 {
            state.glitches.fetch_add(1, Relaxed);
        }
        if end >= previous {
            elapsed = (end - previous).round() as u64;
        }
    }
    state.frames.fetch_add(elapsed, Relaxed);
}
impl RenderStream for Io {
    fn format(&self) -> Format {
        self.observed_format()
    }
    fn writable(&self) -> usize {
        self.stalled();
        if self.format_changed() || self.layout_faults() != 0 {
            return 0;
        }
        self.state.queue.writable() / self.state.format.channels as usize
            * self.state.format.channels as usize
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        self.stalled();
        if self.format_changed() || self.layout_faults() != 0 {
            return 0;
        }
        let channels = self.state.format.channels as usize;
        let written = unsafe {
            self.state
                .queue
                .push(&samples[..samples.len() / channels * channels])
        };
        if written != 0 {
            self.state.first_write.store(true, Release);
        }
        written
    }
    fn frames_played(&self) -> u64 {
        self.stalled();
        self.state.frames.load(Relaxed)
    }
    fn underruns(&self) -> u64 {
        self.state.underruns.load(Relaxed)
    }
    fn set_device_tap(&mut self, tap: DeviceTap) -> bool {
        self.state.device_tap.set(tap);
        true
    }
    fn latency_frames(&self) -> u32 {
        self.latency
    }
}
pub(crate) struct Input {
    // Field order stops the callback before destroying the aggregate and tap.
    pub io: Io,
    pub _tap: crate::tap::Tap,
}
impl CaptureStream for Io {
    fn format(&self) -> Format {
        self.observed_format()
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        if self.format_changed() {
            return 0;
        }
        let channels = self.state.format.channels as usize;
        let n = out.len() / channels * channels;
        unsafe { self.state.queue.pop(&mut out[..n]) }
    }
    fn stats(&self) -> CaptureStats {
        CaptureStats {
            frames_captured: self.state.captured.load(Relaxed),
            overrun_frames: self.state.lost.load(Relaxed),
            glitches: self.state.glitches.load(Relaxed),
        }
    }
}
impl CaptureStream for Input {
    fn format(&self) -> Format {
        CaptureStream::format(&self.io)
    }
    fn read(&mut self, out: &mut [f32]) -> usize {
        CaptureStream::read(&mut self.io, out)
    }
    fn stats(&self) -> CaptureStats {
        CaptureStream::stats(&self.io)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_output_reports_once_even_while_callback_clock_advances() {
        let state = Arc::new(State::new(
            Format::DEFAULT,
            false,
            Audibility::DigitalSilence,
        ));
        let errors = Arc::new(Mutex::new(VecDeque::new()));
        // No device or callback is opened by this test.
        let mut io = Io {
            device: 0,
            proc: None,
            context: None,
            state,
            latency: 0,
            listeners: Vec::new(),
            started: Instant::now() - std::time::Duration::from_secs(4),
            health: Mutex::new(crate::health::OutputHealth::default()),
            reported_stall: AtomicBool::new(false),
            output_errors: None,
            private_device: None,
        };
        io.supervise_output(OutputId("frozen-output".into()), errors.clone());
        io.health
            .lock()
            .unwrap()
            .stalled(std::time::Duration::ZERO, true);
        io.state.format_changed.store(true, Release);
        advance_clock(&io.state, 128, Some(0.0));
        assert_eq!(io.frames_played(), 128);
        assert_eq!(io.writable(), 0);
        assert_eq!(io.write(&[0.0; 8]), 0);
        advance_clock(&io.state, 128, Some(128.0));
        assert_eq!(io.frames_played(), 256);
        let errors = errors.lock().unwrap();
        assert_eq!(errors.len(), 1);
        assert!(
            matches!(&errors[0], BackendError::Output(output, _) if output.0 == "frozen-output")
        );
    }

    #[test]
    fn device_tap_sees_planar_output_interleaved_before_safety_zeroing() {
        let state = State::new(Format::DEFAULT, false, Audibility::DigitalSilence);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = seen.clone();
        state.device_tap.set(Box::new(move |samples| {
            observed.lock().unwrap().extend_from_slice(samples);
        }));
        let mut left = [1.0f32; 3];
        let mut right = [1.0f32; 3];
        let buffer = |data: *mut f32| AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: 12,
            mData: data.cast(),
        };
        unsafe {
            state.queue.push(&[0.5, -0.5, 0.25, -0.25]);
            process(
                &state,
                &[],
                &[buffer(left.as_mut_ptr()), buffer(right.as_mut_ptr())],
            );
        }
        assert_eq!(
            *seen.lock().unwrap(),
            vec![0.5, -0.5, 0.25, -0.25, 0.0, 0.0]
        );
        assert_eq!(left, [0.0; 3]);
        assert_eq!(right, [0.0; 3]);
    }

    #[test]
    fn digital_silence_consumes_audio_and_counts_clock_and_underruns() {
        let state = State::new(Format::DEFAULT, false, Audibility::DigitalSilence);
        let mut samples = [1.0f32; 8];
        let b = AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: 32,
            mData: samples.as_mut_ptr().cast(),
        };
        unsafe {
            state.queue.push(&[0.5, -0.5, 0.25, -0.25]);
            state.first_write.store(true, Release);
            advance_clock(&state, 4, Some(100.0));
            process(&state, &[], &[b]);
        }
        assert_eq!(samples, [0.0; 8]);
        assert_eq!(state.frames.load(Relaxed), 4);
        assert_eq!(state.underruns.load(Relaxed), 1);
        assert_eq!(state.queue.len(), 0);
    }
    #[test]
    fn mute_gate_silences_previously_queued_samples_at_the_final_write() {
        let state = State::new(Format::DEFAULT, false, Audibility::Audible);
        let mut samples = [0.0f32; 4];
        let b = AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: 16,
            mData: samples.as_mut_ptr().cast(),
        };
        unsafe {
            state.queue.push(&[0.5, -0.5, 0.25, -0.25]);
        }
        // This models muting after data was already accepted by the render queue.
        state.mute_gate.store(true, Release);
        unsafe {
            process(&state, &[], &[b]);
        }
        assert_eq!(samples, [0.0; 4]);
        assert_eq!(state.queue.len(), 0);
        state.mute_gate.store(false, Release);
        unsafe {
            state.queue.push(&[0.5, -0.5, 0.25, -0.25]);
            process(&state, &[], &[b]);
        }
        assert_eq!(samples, [0.5, -0.5, 0.25, -0.25]);
    }
    #[test]
    fn timestamps_count_skipped_cycles_and_resets_without_fabricating_time() {
        let state = State::new(Format::DEFAULT, true, Audibility::DigitalSilence);
        advance_clock(&state, 128, Some(2048.0));
        advance_clock(&state, 128, Some(2176.0));
        advance_clock(&state, 128, Some(2560.0));
        assert_eq!(state.frames.load(Relaxed), 640);
        assert_eq!(state.glitches.load(Relaxed), 1);
        advance_clock(&state, 128, Some(0.0));
        assert_eq!(state.frames.load(Relaxed), 768);
        assert_eq!(state.glitches.load(Relaxed), 2);
        advance_clock(&state, 128, None);
        assert_eq!(state.frames.load(Relaxed), 768);
        // A malformed buffer callback has a timestamp but unknown duration.
        let state = State::new(Format::DEFAULT, true, Audibility::DigitalSilence);
        advance_clock(&state, 128, Some(0.0));
        advance_clock(&state, 0, Some(128.0));
        advance_clock(&state, 128, Some(256.0));
        assert_eq!(state.frames.load(Relaxed), 384);
        assert_eq!(state.glitches.load(Relaxed), 0);
    }
    #[test]
    fn preroll_layout_faults_and_rate_changes_are_separate_from_underruns() {
        let state = State::new(Format::DEFAULT, false, Audibility::DigitalSilence);
        let mut samples = [1.0f32; 8];
        let b = AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: 32,
            mData: samples.as_mut_ptr().cast(),
        };
        unsafe {
            process(&state, &[], &[b]);
            process(&state, &[], &[]);
        }
        assert_eq!(state.underruns.load(Relaxed), 0);
        assert_eq!(state.layout_faults.load(Relaxed), 1);
        assert_eq!(state.glitches.load(Relaxed), 0);
        state.first_write.store(true, Release);
        unsafe {
            process(&state, &[], &[b]);
        }
        // A layout fault freezes later callbacks even if their shape recovers.
        assert_eq!(state.underruns.load(Relaxed), 0);
        unsafe {
            state.queue.push(&[0.25; 8]);
        }
        state.format_changed.store(true, Release);
        unsafe {
            process(&state, &[], &[b]);
        }
        assert_eq!(samples, [0.0; 8]);
        assert_eq!(state.queue.len(), 8);
        assert_eq!(state.underruns.load(Relaxed), 0);
    }
    #[test]
    fn planar_capture_interleaves_and_counts_overruns() {
        let state = State::new(
            Format {
                sample_rate: 4,
                channels: 2,
            },
            true,
            Audibility::DigitalSilence,
        );
        let mut l = [0.25f32, -0.5, 0.75];
        let mut r = [-0.25f32, 0.5, -0.75];
        let b = |p: *mut f32| AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: 12,
            mData: p.cast(),
        };
        unsafe {
            process(&state, &[b(l.as_mut_ptr()), b(r.as_mut_ptr())], &[]);
        }
        let mut out = [0.0; 4];
        unsafe {
            assert_eq!(state.queue.pop(&mut out), 4);
        }
        assert_eq!(out, [0.25, -0.25, -0.5, 0.5]);
        assert_eq!(state.lost.load(Relaxed), 1);
    }
    #[test]
    fn capture_interleaved_fast_path_pushes_and_counts_overrun() {
        let state = State::new(
            Format {
                sample_rate: 4,
                channels: 2,
            },
            true,
            Audibility::DigitalSilence,
        );
        let mut interleaved = [0.25f32, -0.25, -0.5, 0.5, 0.75, -0.75];
        let buf = AudioBuffer {
            mNumberChannels: 2,
            mDataByteSize: (interleaved.len() * 4) as u32,
            mData: interleaved.as_mut_ptr().cast(),
        };
        unsafe {
            process(&state, &[buf], &[]);
        }
        let mut out = [0.0; 4];
        unsafe {
            assert_eq!(state.queue.pop(&mut out), 4);
        }
        assert_eq!(out, [0.25, -0.25, -0.5, 0.5]);
        assert_eq!(state.lost.load(Relaxed), 1);
        assert_eq!(state.captured.load(Relaxed), 3);
    }
}
