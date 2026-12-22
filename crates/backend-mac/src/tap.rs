// Adapted from AudioNet (MIT), third_party/audionet/crates/audionet-coreaudio/src/mute.rs. See third_party/audionet/LICENSE.
use crate::hal;
use audio_types::BackendError;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
    sel, AnyThread, Message,
};
use objc2_core_audio::*;
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use std::{
    ffi::CStr,
    ptr::NonNull,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Tap {
    pub tap: u32,
    pub aggregate: u32,
}
unsafe impl Send for Tap {}
impl Drop for Tap {
    fn drop(&mut self) {
        unsafe {
            if self.aggregate != 0 {
                let _ = AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if self.tap != 0 {
                let _ = AudioHardwareDestroyProcessTap(self.tap);
            }
        }
    }
}
fn key(k: &CStr) -> Retained<NSString> {
    NSString::from_str(&k.to_string_lossy())
}
fn object<T: AsRef<AnyObject>>(o: &T) -> Retained<AnyObject> {
    let any: &AnyObject = o.as_ref();
    any.retain()
}
impl Tap {
    /// Own a private output aggregate so buffer tuning never changes the
    /// physical endpoint's global buffer setting used by other applications.
    pub(crate) fn render_device(output: &str) -> Result<Self, BackendError> {
        let output = NSString::from_str(output);
        let sub: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_retained_objects(
            &[&*key(kAudioSubDeviceUIDKey)],
            &[object(&*output)],
        );
        let subs = NSArray::from_retained_slice(&[sub]);
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let uid = NSString::from_str(&format!(
            "{}render.{}.{}",
            crate::policy::TAP_UID_PREFIX,
            std::process::id(),
            NEXT.fetch_add(1, Relaxed)
        ));
        let name = NSString::from_str("any-app-any-speaker output");
        let private = NSNumber::new_bool(true);
        let keys = [
            key(kAudioAggregateDeviceUIDKey),
            key(kAudioAggregateDeviceNameKey),
            key(kAudioAggregateDeviceIsPrivateKey),
            key(kAudioAggregateDeviceSubDeviceListKey),
            key(kAudioAggregateDeviceMainSubDeviceKey),
        ];
        let refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dictionary: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(
                &refs,
                &[
                    object(&*uid),
                    object(&*name),
                    object(&*private),
                    object(&*subs),
                    object(&*output),
                ],
            );
        let cf = unsafe {
            &*((&*dictionary as *const NSDictionary<NSString, AnyObject>).cast::<CFDictionary>())
        };
        let mut device = Self {
            tap: 0,
            aggregate: 0,
        };
        unsafe {
            hal::check(
                AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut device.aggregate)),
                "create the private output device",
            )?;
        }
        Ok(device)
    }
    // Only called after permission preflight, except the explicitly requested morning grant command.
    pub fn create(processes: &[u32], exclude: bool, mute: bool) -> Result<Self, BackendError> {
        crate::events::prepare_notifications()?;
        let ids: Vec<_> = processes.iter().map(|p| NSNumber::new_u32(*p)).collect();
        let processes = NSArray::from_retained_slice(&ids);
        let description = unsafe {
            if exclude {
                CATapDescription::initStereoGlobalTapButExcludeProcesses(
                    CATapDescription::alloc(),
                    &processes,
                )
            } else {
                CATapDescription::initStereoMixdownOfProcesses(
                    CATapDescription::alloc(),
                    &processes,
                )
            }
        };
        unsafe {
            description.setPrivate(true);
            description.setName(&NSString::from_str("any-app-any-speaker capture"));
            description.setMuteBehavior(if mute {
                // Retain mute even if a clock/output disappears while IO is rebuilt.
                // Process-owned tap destruction restores direct playback; the crash proof
                // must verify abrupt-exit cleanup before promising it in the UI.
                CATapMuteBehavior::Muted
            } else {
                CATapMuteBehavior::Unmuted
            });
        }
        let mut tap = Self {
            tap: 0,
            aggregate: 0,
        };
        unsafe {
            hal::check(
                AudioHardwareCreateProcessTap(Some(&description), &mut tap.tap),
                "create a process tap (macOS 14.2 or later is required)",
            )?;
        }
        // A tap-only aggregate, as supported by Apple's tap sample. Attaching
        // the default output also attaches its inputs (BlackHole/headsets);
        // channels-in is descriptive, not an input-disabling switch.
        // No hardware subdevice means no microphone or default-output dependency.
        let uid = hal::string(tap.tap, kAudioTapPropertyUID)?;
        let sub: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(&[&*key(kAudioSubTapUIDKey)], &[object(&*uid)]);
        let taps = NSArray::from_retained_slice(&[sub]);
        static INSTANCE: AtomicU32 = AtomicU32::new(0);
        let uid = NSString::from_str(&format!(
            "{}{}.{}",
            crate::policy::TAP_UID_PREFIX,
            std::process::id(),
            INSTANCE.fetch_add(1, Relaxed)
        ));
        let name = NSString::from_str("any-app-any-speaker capture");
        let yes = NSNumber::new_bool(true);
        let no = NSNumber::new_bool(false);
        let keys = [
            key(kAudioAggregateDeviceUIDKey),
            key(kAudioAggregateDeviceNameKey),
            key(kAudioAggregateDeviceIsPrivateKey),
            key(kAudioAggregateDeviceTapListKey),
            key(kAudioAggregateDeviceTapAutoStartKey),
        ];
        let refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dictionary: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(
                &refs,
                &[
                    object(&*uid),
                    object(&*name),
                    object(&*yes),
                    object(&*taps),
                    // AudioHardware.h: true makes Start wait for first app audio.
                    object(&*no),
                ],
            );
        let cf = unsafe {
            &*((&*dictionary as *const NSDictionary<NSString, AnyObject>).cast::<CFDictionary>())
        };
        unsafe {
            hal::check(
                AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut tap.aggregate)),
                "create the private tap device",
            )?;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if hal::scalar::<u32>(tap.aggregate, kAudioDevicePropertyDeviceIsAlive).unwrap_or(0)
                != 0
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(BackendError::Os(
                    "The private capture device did not become ready.".into(),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(tap)
    }
}

fn description(tap: u32) -> Result<Retained<CATapDescription>, BackendError> {
    let pointer: *mut CATapDescription = hal::scalar(tap, kAudioTapPropertyDescription)?;
    // No documented +1 ownership for this object property. Retain our own
    // reference rather than consuming/releasing HAL's reference with from_raw.
    unsafe { Retained::retain(pointer) }
        .ok_or_else(|| BackendError::Os("Core Audio returned no tap description.".into()))
}
fn set_description(tap: u32, description: &CATapDescription) -> Result<(), BackendError> {
    let pointer: *const CATapDescription = description;
    unsafe {
        hal::check(
            AudioObjectSetPropertyData(
                tap,
                NonNull::from(&hal::address(
                    kAudioTapPropertyDescription,
                    kAudioObjectPropertyScopeGlobal,
                )),
                0,
                std::ptr::null(),
                std::mem::size_of_val(&pointer) as u32,
                NonNull::from(&pointer).cast(),
            ),
            "update the process tap",
        )
    }
}
pub(crate) fn update_processes(tap: u32, ids: &[u32]) -> Result<(), BackendError> {
    update_membership(tap, ids, None)
}
pub(crate) fn update_membership(
    tap: u32,
    ids: &[u32],
    bundles: Option<&[String]>,
) -> Result<(), BackendError> {
    let description = description(tap)?;
    let ids: Vec<_> = ids.iter().map(|p| NSNumber::new_u32(*p)).collect();
    unsafe {
        description.setProcesses(&NSArray::from_retained_slice(&ids));
    }
    if let Some(bundles) = bundles {
        set_restore(&description, bundles)?;
    }
    set_description(tap, &description)
}
pub(crate) fn supports_restore() -> bool {
    let description = unsafe {
        CATapDescription::initStereoMixdownOfProcesses(
            CATapDescription::alloc(),
            &NSArray::from_retained_slice(&[]),
        )
    };
    unsafe {
        let restore: Bool =
            msg_send![&*description, respondsToSelector: sel!(setProcessRestoreEnabled:)];
        let bundles: Bool = msg_send![&*description, respondsToSelector: sel!(setBundleIDs:)];
        restore.as_bool() && bundles.as_bool()
    }
}
pub(crate) fn configure_restore(tap: u32, bundle_ids: &[String]) -> Result<(), BackendError> {
    let description = description(tap)?;
    set_restore(&description, bundle_ids)?;
    set_description(tap, &description)
}
fn set_restore(description: &CATapDescription, bundle_ids: &[String]) -> Result<(), BackendError> {
    let supported: Bool =
        unsafe { msg_send![description, respondsToSelector: sel!(setProcessRestoreEnabled:)] };
    if !supported.as_bool() {
        return Err(BackendError::Os(
            "App mute across relaunch requires macOS 26 or later.".into(),
        ));
    }
    let strings: Vec<_> = bundle_ids.iter().map(|s| NSString::from_str(s)).collect();
    let ids = NSArray::from_retained_slice(&strings);
    // Root and root-prefixed helpers only. Never persist shared helper identities.
    unsafe {
        let _: () = msg_send![description, setBundleIDs: &*ids];
        let _: () = msg_send![description, setProcessRestoreEnabled: Bool::NO];
    }
    Ok(())
}
