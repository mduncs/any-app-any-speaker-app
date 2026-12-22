//! Best-effort thread-local realtime scheduling. No prompts or global changes.
#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    #[link(name = "avrt")]
    unsafe extern "system" {
        fn AvSetMmThreadCharacteristicsW(name: *const u16, index: *mut u32) -> *mut c_void;
        fn AvRevertMmThreadCharacteristics(handle: *mut c_void) -> i32;
    }
    pub struct Priority(*mut c_void);
    impl Priority {
        pub fn enter() -> Self {
            let name: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
            let mut index = 0;
            // SAFETY: terminated UTF-16 and valid out pointer; handle stays on this thread.
            Self(unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index) })
        }
        pub fn active(&self) -> bool {
            !self.0.is_null()
        }
    }
    impl Drop for Priority {
        fn drop(&mut self) {
            if self.active() {
                unsafe {
                    AvRevertMmThreadCharacteristics(self.0);
                }
            }
        }
    }
}
#[cfg(target_os = "macos")]
mod platform {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_mach_thread_np(thread: usize) -> u32;
        fn mach_timebase_info(info: *mut Timebase) -> i32;
        fn thread_policy_set(thread: u32, flavor: i32, policy: *const i32, count: u32) -> i32;
        fn thread_policy_get(
            thread: u32,
            flavor: i32,
            policy: *mut i32,
            count: *mut u32,
            default: *mut i32,
        ) -> i32;
    }
    pub struct Priority {
        thread: u32,
        old: [i32; 4],
        was_default: bool,
        active: bool,
    }
    impl Priority {
        pub fn enter() -> Self {
            // SAFETY: current thread, correctly sized Mach policy buffers, no port ownership taken.
            unsafe {
                let thread = pthread_mach_thread_np(pthread_self());
                let mut old = [0; 4];
                let mut count = 4;
                let mut default = 0;
                let got =
                    thread_policy_get(thread, 2, old.as_mut_ptr(), &mut count, &mut default) == 0;
                let mut tb = Timebase { numer: 0, denom: 0 };
                let ok = mach_timebase_info(&mut tb) == 0 && tb.numer != 0;
                let ticks = |ns: u64| {
                    ((ns * tb.denom as u64) / tb.numer.max(1) as u64).min(i32::MAX as u64) as i32
                };
                let policy = [ticks(4_000_000), ticks(1_000_000), ticks(2_000_000), 1];
                let active = got && ok && thread_policy_set(thread, 2, policy.as_ptr(), 4) == 0;
                Self {
                    thread,
                    old,
                    was_default: default != 0,
                    active,
                }
            }
        }
        pub fn active(&self) -> bool {
            self.active
        }
    }
    impl Drop for Priority {
        fn drop(&mut self) {
            if self.active {
                unsafe {
                    if self.was_default {
                        thread_policy_set(self.thread, 0, std::ptr::null(), 0);
                    } else {
                        thread_policy_set(self.thread, 2, self.old.as_ptr(), 4);
                    }
                }
            }
        }
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub struct Priority;
    impl Priority {
        pub fn enter() -> Self {
            Self
        }
        pub fn active(&self) -> bool {
            false
        }
    }
}
pub use platform::Priority;
