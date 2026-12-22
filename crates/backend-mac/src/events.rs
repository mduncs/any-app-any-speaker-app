use crate::hal;
use audio_types::{BackendError, BackendEvent};
use objc2_core_audio::*;
use std::{
    collections::BTreeSet,
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering::*},
        Arc, OnceLock,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
// AudioHardwareDeprecated.h documents NULL as requesting HAL's own notification
// thread. Daemons do not pump CFRunLoopGetMain(), so select this before listeners.
pub(crate) fn prepare_notifications() -> Result<(), BackendError> {
    static STATUS: OnceLock<i32> = OnceLock::new();
    let status = *STATUS.get_or_init(|| {
        let run_loop: *const c_void = std::ptr::null();
        unsafe {
            AudioObjectSetPropertyData(
                kAudioObjectSystemObject as u32,
                NonNull::from(&hal::address(
                    u32::from_be_bytes(*b"rnlp"),
                    kAudioObjectPropertyScopeGlobal,
                )),
                0,
                std::ptr::null(),
                std::mem::size_of_val(&run_loop) as u32,
                NonNull::from(&run_loop).cast(),
            )
        }
    });
    hal::check(status, "enable audio notifications without a main run loop")
}
struct State {
    flags: AtomicU32,
    stop: AtomicBool,
}
pub(crate) struct Subscription {
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}
struct Registrations(Vec<(u32, AudioObjectPropertyAddress, *const State)>);
// The raw pointers each own an Arc reference. Only the event worker manages registrations.
unsafe impl Send for Registrations {}
impl Registrations {
    fn refresh(&mut self, state: &Arc<State>) {
        let global = kAudioObjectPropertyScopeGlobal;
        let system = kAudioObjectSystemObject as u32;
        let mut desired = BTreeSet::new();
        for selector in [
            kAudioHardwarePropertyDevices,
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioHardwarePropertyProcessObjectList,
        ] {
            desired.insert((system, selector, global));
        }
        if let Ok(devices) = hal::ids(system, kAudioHardwarePropertyDevices, global) {
            for device in devices {
                for selector in [
                    kAudioDevicePropertyNominalSampleRate,
                    kAudioDevicePropertyDeviceIsAlive,
                    kAudioObjectPropertyName,
                ] {
                    desired.insert((device, selector, global));
                }
            }
        }
        if let Ok(processes) = hal::ids(system, kAudioHardwarePropertyProcessObjectList, global) {
            for process in processes {
                desired.insert((process, kAudioProcessPropertyIsRunningOutput, global));
            }
        }
        self.0.retain(|(object, address, context)| {
            let key = (*object, address.mSelector, address.mScope);
            if desired.remove(&key) {
                true
            } else {
                remove(*object, address, *context);
                false
            }
        });
        for (object, selector, scope) in desired {
            let address = hal::address(selector, scope);
            let context = Arc::into_raw(state.clone());
            if unsafe {
                AudioObjectAddPropertyListener(
                    object,
                    NonNull::from(&address),
                    Some(changed),
                    context.cast_mut().cast(),
                )
            } == 0
            {
                self.0.push((object, address, context));
            } else {
                unsafe {
                    drop(Arc::from_raw(context));
                }
            }
        }
    }
}
fn remove(object: u32, address: &AudioObjectPropertyAddress, context: *const State) {
    // If HAL refuses removal, retain the context for a possible late callback.
    if unsafe {
        AudioObjectRemovePropertyListener(
            object,
            NonNull::from(address),
            Some(changed),
            context.cast_mut().cast(),
        )
    } == 0
    {
        unsafe {
            drop(Arc::from_raw(context));
        }
    }
}
impl Drop for Registrations {
    fn drop(&mut self) {
        for (object, address, context) in self.0.drain(..) {
            remove(object, &address, context);
        }
    }
}
impl Subscription {
    pub fn new(callback: Box<dyn Fn(BackendEvent) + Send + Sync>) -> Self {
        let state = Arc::new(State {
            flags: AtomicU32::new(0),
            stop: AtomicBool::new(false),
        });
        let mut registrations = Registrations(Vec::new());
        let notifications = prepare_notifications().is_ok();
        if notifications {
            registrations.refresh(&state);
        }
        let worker_state = state.clone();
        let worker = thread::Builder::new()
            .name("coreaudio-events".into())
            .spawn(move || {
                while !worker_state.stop.load(Acquire) {
                    let flags = if notifications {
                        worker_state.flags.swap(0, AcqRel)
                    } else {
                        1 | 2 | 4
                    };
                    if notifications && flags & (1 | 4) != 0 {
                        registrations.refresh(&worker_state);
                    }
                    for (bit, event) in [
                        (1, BackendEvent::OutputsChanged),
                        (2, BackendEvent::DefaultOutputChanged),
                        (4, BackendEvent::AppsChanged),
                    ] {
                        if flags & bit != 0 {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                callback(event)
                            }));
                        }
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            })
            .ok();
        Self {
            state,
            thread: worker,
        }
    }
}
unsafe extern "C-unwind" fn changed(
    _object: u32,
    count: u32,
    addresses: NonNull<AudioObjectPropertyAddress>,
    context: *mut c_void,
) -> i32 {
    let state = &*context.cast::<State>();
    for address in std::slice::from_raw_parts(addresses.as_ptr(), count as usize) {
        let selector = address.mSelector;
        let bit = if selector == kAudioHardwarePropertyDefaultOutputDevice {
            2
        } else if selector == kAudioHardwarePropertyProcessObjectList
            || selector == kAudioProcessPropertyIsRunningOutput
        {
            4
        } else {
            1
        };
        state.flags.fetch_or(bit, Release);
    }
    0
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.state.stop.store(true, Release);
        if let Some(worker) = self.thread.take() {
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listener_callback_records_all_event_classes_without_dispatching_user_code() {
        let state = Arc::new(State {
            flags: AtomicU32::new(0),
            stop: AtomicBool::new(false),
        });
        let mut addresses = [
            hal::address(
                kAudioHardwarePropertyDefaultOutputDevice,
                kAudioObjectPropertyScopeGlobal,
            ),
            hal::address(
                kAudioProcessPropertyIsRunningOutput,
                kAudioObjectPropertyScopeGlobal,
            ),
            hal::address(
                kAudioDevicePropertyNominalSampleRate,
                kAudioObjectPropertyScopeGlobal,
            ),
        ];
        unsafe {
            changed(
                0,
                addresses.len() as u32,
                NonNull::new(addresses.as_mut_ptr()).unwrap(),
                Arc::as_ptr(&state).cast_mut().cast(),
            );
        }
        assert_eq!(state.flags.load(Acquire), 1 | 2 | 4);
    }
}
