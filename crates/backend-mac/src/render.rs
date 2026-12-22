//! The sample path used by the HAL callback, independently testable without a device.
use crate::{device_tap::TapSlot, queue::Queue};
use audio_types::Audibility;
use std::sync::atomic::{AtomicBool, Ordering::Acquire};

#[allow(clippy::too_many_arguments)] // One call site on the realtime path; a struct would only add indirection.
pub(crate) fn render(
    queue: &Queue,
    channels: usize,
    frames: usize,
    frozen: bool,
    mute: &AtomicBool,
    audibility: Audibility,
    tap: &TapSlot,
    mut write: impl FnMut(usize, &[f32]),
) -> usize {
    // A fixed interleaved block also covers arbitrarily large/planar HAL buffers
    // without callback allocation. A tap may be called several times per IO cycle.
    let mut scratch = [0.0f32; 2048];
    let chunk_frames = scratch.len() / channels;
    let mut missing = 0;
    let mut offset = 0;
    while offset < frames {
        let count = (frames - offset).min(chunk_frames);
        let samples = &mut scratch[..count * channels];
        samples.fill(0.0);
        if !frozen {
            // The stream and callback are the queue's single producer/consumer.
            let read = unsafe { queue.pop(samples) };
            missing += count - read / channels;
        }
        if mute.load(Acquire) {
            samples.fill(0.0);
        }
        // Includes queued samples, underrun padding and the final mixer mute gate.
        // DigitalSilence is the test-only boundary after instrumentation.
        tap.call(samples);
        if audibility == Audibility::DigitalSilence {
            samples.fill(0.0);
        }
        write(offset, samples);
        offset += count;
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn device_tap_sees_exact_interleaved_samples_and_underrun_before_digital_silence() {
        let queue = Queue::new(16);
        let input = [0.5f32, -0.5, 0.25, -0.0];
        unsafe {
            queue.push(&input);
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let observed = seen.clone();
        let tap = TapSlot::default();
        tap.set(Box::new(move |samples| {
            observed.lock().unwrap().extend_from_slice(samples)
        }));
        let mut device = [1.0; 8];
        let missing = render(
            &queue,
            2,
            4,
            false,
            &AtomicBool::new(false),
            Audibility::DigitalSilence,
            &tap,
            |frame, samples| device[frame * 2..frame * 2 + samples.len()].copy_from_slice(samples),
        );
        let expected = [0.5f32, -0.5, 0.25, -0.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            seen.lock()
                .unwrap()
                .iter()
                .map(|v| f32::to_bits(*v))
                .collect::<Vec<_>>(),
            expected.map(f32::to_bits)
        );
        assert_eq!(device, [0.0; 8]);
        assert_eq!(missing, 2);
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn final_mute_and_frozen_format_are_visible_to_tap_and_preserve_queue_rules() {
        let queue = Queue::new(16);
        let tap = TapSlot::default();
        tap.set(Box::new(|samples| {
            assert!(samples.iter().all(|v| v.to_bits() == 0))
        }));
        let muted = AtomicBool::new(true);
        unsafe {
            queue.push(&[0.5; 8]);
        }
        render(
            &queue,
            2,
            4,
            false,
            &muted,
            Audibility::DigitalSilence,
            &tap,
            |_, samples| assert_eq!(samples, &[0.0; 8]),
        );
        assert_eq!(queue.len(), 0);
        unsafe {
            queue.push(&[0.5; 8]);
        }
        assert_eq!(
            render(
                &queue,
                2,
                4,
                true,
                &AtomicBool::new(false),
                Audibility::DigitalSilence,
                &tap,
                |_, samples| assert_eq!(samples, &[0.0; 8])
            ),
            0
        );
        assert_eq!(queue.len(), 8);
    }

    #[test]
    fn large_multichannel_callback_keeps_chunk_boundaries_frame_aligned() {
        let channels = 3;
        let frames = 1500;
        let input: Vec<f32> = (0..frames * channels).map(|s| s as f32 / 8192.0).collect();
        let queue = Queue::new(input.len());
        unsafe {
            queue.push(&input);
        }
        let expected = input.clone();
        let mut offset = 0;
        let tap = TapSlot::default();
        tap.set(Box::new(move |samples| {
            assert_eq!(samples.len() % channels, 0);
            assert_eq!(samples, &expected[offset..offset + samples.len()]);
            offset += samples.len();
        }));
        let mut written_frames = 0;
        assert_eq!(
            render(
                &queue,
                channels,
                frames,
                false,
                &AtomicBool::new(false),
                Audibility::DigitalSilence,
                &tap,
                |frame, samples| {
                    assert_eq!(frame, written_frames);
                    assert!(samples.iter().all(|s| *s == 0.0));
                    written_frames += samples.len() / channels;
                }
            ),
            0
        );
        assert_eq!(written_frames, frames);
    }
    #[test]
    fn mixer_instrument_survives_stream_recreation_with_silent_device_writes() {
        let tap = Arc::new(TapSlot::default());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let observed = seen.clone();
        tap.set(Box::new(move |samples| {
            observed.lock().unwrap().extend_from_slice(samples)
        }));
        // Mirrors the mixer's two successive IO states sharing one instrumentation slot.
        for (input, muted) in [
            ([0.25, -0.5], false),
            ([0.75, -1.0], true),
            ([0.5, -0.25], false),
        ] {
            let queue = Queue::new(4);
            unsafe {
                queue.push(&input);
            }
            let stream_tap = tap.clone();
            render(
                &queue,
                2,
                1,
                false,
                &AtomicBool::new(muted),
                Audibility::DigitalSilence,
                &stream_tap,
                |_, device| assert_eq!(device, &[0.0, 0.0]),
            );
        }
        assert_eq!(
            *seen.lock().unwrap(),
            vec![0.25, -0.5, 0.0, 0.0, 0.5, -0.25]
        );
    }
}
