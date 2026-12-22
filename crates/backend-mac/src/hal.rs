use audio_types::{BackendError, Format};
use objc2::rc::Retained;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription};
use objc2_foundation::NSString;
use std::{
    ffi::c_void,
    mem::{size_of, MaybeUninit},
    ptr::NonNull,
};

pub(crate) fn check(status: i32, action: &str) -> Result<(), BackendError> {
    if status == 0 {
        Ok(())
    } else {
        Err(BackendError::Os(format!("Core Audio could not {action} (error {status}); the device or app may have disconnected.")))
    }
}
pub(crate) fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}
// T must match the property's documented fixed-size representation.
pub(crate) unsafe fn get<T: Copy>(id: u32, selector: u32, scope: u32) -> Result<T, BackendError> {
    let mut value = MaybeUninit::<T>::uninit();
    let mut size = size_of::<T>() as u32;
    check(
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address(selector, scope)),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(value.as_mut_ptr()).cast(),
        ),
        "read an audio property",
    )?;
    if size as usize != size_of::<T>() {
        return Err(BackendError::Os(
            "Core Audio returned an unexpected property size.".into(),
        ));
    }
    Ok(value.assume_init())
}
pub(crate) fn scalar<T: Copy>(id: u32, selector: u32) -> Result<T, BackendError> {
    unsafe { get(id, selector, kAudioObjectPropertyScopeGlobal) }
}
/// Only call for our private aggregate, never a physical/shared device.
pub(crate) fn small_private_buffer(id: u32) {
    let Ok(range) = scalar::<objc2_core_audio_types::AudioValueRange>(
        id,
        kAudioDevicePropertyBufferFrameSizeRange,
    ) else {
        return;
    };
    let frames = 128u32.clamp(
        range.mMinimum.max(1.) as u32,
        range.mMaximum.max(range.mMinimum).max(1.) as u32,
    );
    let address = address(
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeGlobal,
    );
    unsafe {
        let _ = AudioObjectSetPropertyData(
            id,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            std::mem::size_of_val(&frames) as u32,
            NonNull::from(&frames).cast(),
        );
    }
}
pub(crate) fn device_latency_frames(id: u32, scope: u32) -> u32 {
    let stream = ids(id, kAudioDevicePropertyStreams, scope)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|stream| scalar::<u32>(stream, kAudioStreamPropertyLatency).ok())
        .max()
        .unwrap_or(0);
    unsafe { get::<u32>(id, kAudioDevicePropertyLatency, scope).unwrap_or(0) }
        .saturating_add(scalar::<u32>(id, kAudioDevicePropertyBufferFrameSize).unwrap_or(0))
        .saturating_add(unsafe {
            get::<u32>(id, kAudioDevicePropertySafetyOffset, scope).unwrap_or(0)
        })
        .saturating_add(stream)
}
pub(crate) fn ids(id: u32, selector: u32, scope: u32) -> Result<Vec<u32>, BackendError> {
    let a = address(selector, scope);
    let mut bytes = 0;
    unsafe {
        check(
            AudioObjectGetPropertyDataSize(
                id,
                NonNull::from(&a),
                0,
                std::ptr::null(),
                NonNull::from(&mut bytes),
            ),
            "list audio objects",
        )?;
        if bytes > 4 * 65536 || bytes % 4 != 0 {
            return Err(BackendError::Os(
                "Core Audio returned an invalid object list.".into(),
            ));
        }
        let mut values = vec![0; bytes as usize / 4];
        if bytes != 0 {
            check(
                AudioObjectGetPropertyData(
                    id,
                    NonNull::from(&a),
                    0,
                    std::ptr::null(),
                    NonNull::from(&mut bytes),
                    NonNull::new(values.as_mut_ptr()).unwrap().cast(),
                ),
                "list audio objects",
            )?;
            values.truncate(bytes as usize / 4);
        }
        if selector == kAudioHardwarePropertyDevices && id == kAudioObjectSystemObject as u32 {
            // Shared inventory filter applies before either input or output use.
            values.retain(|id| {
                string(*id, kAudioDevicePropertyDeviceUID)
                    .is_ok_and(|uid| !crate::policy::internal_device(&uid.to_string()))
            });
        }
        Ok(values)
    }
}
pub(crate) fn string(id: u32, selector: u32) -> Result<Retained<NSString>, BackendError> {
    let ptr: *mut NSString = scalar(id, selector)?;
    // HAL string properties are returned with a reference owned by the caller.
    unsafe { Retained::from_raw(ptr) }
        .ok_or_else(|| BackendError::Os("Core Audio returned an empty audio identifier.".into()))
}
pub(crate) fn own_process() -> Result<u32, BackendError> {
    let pid = std::process::id() as i32;
    let a = address(
        kAudioHardwarePropertyTranslatePIDToProcessObject,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut object = 0u32;
    let mut size = 4;
    unsafe {
        check(
            AudioObjectGetPropertyData(
                kAudioObjectSystemObject as u32,
                NonNull::from(&a),
                4,
                (&pid as *const i32).cast::<c_void>(),
                NonNull::from(&mut size),
                NonNull::from(&mut object).cast(),
            ),
            "identify our own audio process",
        )?;
    }
    // A source-only daemon has no HAL process object yet. Positive membership
    // still excludes our PID on every refresh, including after output starts.
    Ok(object)
}
pub(crate) fn stream_format(
    id: u32,
    scope: u32,
) -> Result<AudioStreamBasicDescription, BackendError> {
    let streams = ids(id, kAudioDevicePropertyStreams, scope)?;
    if streams.len() != 1 {
        return Err(BackendError::Os(
            "This device must expose one native audio stream.".into(),
        ));
    }
    scalar(streams[0], kAudioStreamPropertyVirtualFormat)
}
/// Read the complete device output AudioBufferList, including planar/multiple streams.
pub(crate) fn output_channels(id: u32) -> Result<u16, BackendError> {
    device_channels(id, kAudioObjectPropertyScopeOutput)
}
pub(crate) fn device_channels(id: u32, scope: u32) -> Result<u16, BackendError> {
    let a = address(kAudioDevicePropertyStreamConfiguration, scope);
    let mut bytes = 0u32;
    unsafe {
        check(
            AudioObjectGetPropertyDataSize(
                id,
                NonNull::from(&a),
                0,
                std::ptr::null(),
                NonNull::from(&mut bytes),
            ),
            "read the output channel configuration",
        )?;
        let header = std::mem::offset_of!(AudioBufferList, mBuffers);
        if (bytes as usize) < header || bytes > 65536 {
            return Err(BackendError::Os(
                "The output channel configuration has an invalid size.".into(),
            ));
        }
        let capacity = bytes as usize;
        let mut storage = vec![0usize; capacity.div_ceil(size_of::<usize>())];
        check(
            AudioObjectGetPropertyData(
                id,
                NonNull::from(&a),
                0,
                std::ptr::null(),
                NonNull::from(&mut bytes),
                NonNull::new(storage.as_mut_ptr()).unwrap().cast(),
            ),
            "read the output channel configuration",
        )?;
        if bytes as usize > capacity || (bytes as usize) < header {
            return Err(BackendError::Os(
                "The output channel configuration changed while reading it.".into(),
            ));
        }
        let list = storage.as_ptr().cast::<AudioBufferList>();
        let n = (*list).mNumberBuffers as usize;
        if header + n * size_of::<AudioBuffer>() > bytes as usize {
            return Err(BackendError::Os(
                "The output channel configuration is incomplete.".into(),
            ));
        }
        let buffers = std::slice::from_raw_parts(
            std::ptr::addr_of!((*list).mBuffers).cast::<AudioBuffer>(),
            n,
        );
        crate::channels::count(buffers.iter().map(|b| b.mNumberChannels))
    }
}

pub(crate) fn output_format(id: u32) -> Result<Format, BackendError> {
    device_format(id, kAudioObjectPropertyScopeOutput)
}
pub(crate) fn device_format(id: u32, scope: u32) -> Result<Format, BackendError> {
    let channels = device_channels(id, scope)?;
    let formats = ids(id, kAudioDevicePropertyStreams, scope)?
        .into_iter()
        .map(|s| scalar(s, kAudioStreamPropertyVirtualFormat).and_then(|a| format(&a)))
        .collect::<Result<Vec<_>, _>>()?;
    crate::channels::native(&formats, channels)
}
pub(crate) fn format(asbd: &AudioStreamBasicDescription) -> Result<Format, BackendError> {
    let f = Format {
        sample_rate: asbd.mSampleRate as u32,
        channels: asbd.mChannelsPerFrame as u16,
    };
    // Native little-endian packed f32 only. Never silently convert or resample.
    if asbd.mFormatID != u32::from_be_bytes(*b"lpcm")
        || asbd.mFormatFlags & 1 == 0
        || asbd.mFormatFlags & 2 != 0
        || asbd.mFormatFlags & 8 == 0
        || asbd.mBitsPerChannel != 32
        || asbd.mFramesPerPacket != 1
        || asbd.mBytesPerFrame
            != 4 * if asbd.mFormatFlags & 32 != 0 {
                1
            } else {
                asbd.mChannelsPerFrame
            }
        || asbd.mBytesPerPacket != asbd.mBytesPerFrame
        || asbd.mChannelsPerFrame == 0
        || asbd.mChannelsPerFrame > 32
        || asbd.mSampleRate != f.sample_rate as f64
        || f.sample_rate == 0
    {
        return Err(BackendError::FormatUnsupported(f));
    }
    Ok(f)
}
