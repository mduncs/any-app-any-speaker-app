use audio_types::Permission;
use objc2_foundation::NSString;
use std::{
    ffi::{c_char, c_void},
    sync::OnceLock,
};
unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}
pub(crate) fn preflight() -> Permission {
    preflight_service("kTCCServiceAudioCapture")
}
pub(crate) fn microphone_preflight() -> Permission {
    preflight_service("kTCCServiceMicrophone")
}
fn preflight_service(service_name: &str) -> Permission {
    // Private API is looked up, never hard-linked. Missing API fails closed.
    static PREFLIGHT: OnceLock<usize> = OnceLock::new();
    let ptr = *PREFLIGHT.get_or_init(|| unsafe {
        let handle = dlopen(
            c"/System/Library/PrivateFrameworks/TCC.framework/TCC".as_ptr(),
            1,
        );
        if handle.is_null() {
            0
        } else {
            dlsym(handle, c"TCCAccessPreflight".as_ptr()) as usize
        }
    });
    if ptr != 0 {
        let service = NSString::from_str(service_name);
        let preflight: unsafe extern "C" fn(*const NSString, *const c_void) -> i32 =
            unsafe { std::mem::transmute(ptr) };
        if unsafe { preflight(&*service, std::ptr::null()) } == 0 {
            return Permission::Granted;
        }
    }
    let setting = if service_name == "kTCCServiceMicrophone" {
        "Microphone"
    } else {
        "Screen & System Audio Recording"
    };
    Permission::Missing(format!("Allow this app in System Settings → Privacy & Security → {setting}, then try again. Permission was checked without showing a prompt."))
}
