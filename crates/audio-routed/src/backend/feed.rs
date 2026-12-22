//! One-shot local reader. Reuse the normal playout and sample-rate converter,
//! but clock them with a timer instead of opening an OS output.
use audio_types::*;
use backend_null::{NullBackend, NullConfig};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(super) struct Slot {
    pub output: OutputInfo,
    live: Arc<AtomicBool>,
    write: Option<DeviceTap>,
}
impl From<InputFeedSink> for Slot {
    fn from(sink: InputFeedSink) -> Self {
        Self {
            output: sink.output,
            live: sink.live,
            write: Some(sink.write),
        }
    }
}
impl Slot {
    pub fn live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }
    pub fn open(
        &mut self,
        id: &OutputId,
        format: Format,
    ) -> Result<(Box<dyn RenderStream>, u32), String> {
        if !self.live()
            || *id != self.output.id
            || format.channels != self.output.channels
            || format.sample_rate != self.output.sample_rate
        {
            return Err("The audio reader disconnected.".into());
        }
        let clock = NullBackend::new(NullConfig {
            format,
            ..Default::default()
        })
        .and_then(|timer| {
            timer.open_output(
                &NullBackend::output_id(),
                format,
                Audibility::DigitalSilence,
            )
        })
        .map_err(|e| e.to_string())?;
        let write = self
            .write
            .take()
            .ok_or("The audio reader is already in use.")?;
        Ok((
            Box::new(ReaderOutput {
                clock,
                live: self.live.clone(),
                write,
            }),
            format.sample_rate / 500,
        ))
    }
}

struct ReaderOutput {
    clock: Box<dyn RenderStream>,
    live: Arc<AtomicBool>,
    write: DeviceTap,
}
impl Drop for ReaderOutput {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}
impl RenderStream for ReaderOutput {
    fn format(&self) -> Format {
        self.clock.format()
    }
    fn writable(&self) -> usize {
        self.clock.writable()
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        if !self.live.load(Ordering::Acquire) {
            return 0;
        }
        let n = self.clock.write(samples);
        (self.write)(&samples[..n]);
        n
    }
    fn frames_played(&self) -> u64 {
        self.clock.frames_played()
    }
    fn underruns(&self) -> u64 {
        self.clock.underruns()
    }
    fn latency_frames(&self) -> u32 {
        self.clock.latency_frames()
    }
}
