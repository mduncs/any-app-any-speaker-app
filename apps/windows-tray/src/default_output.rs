//! V13: makes one of this PC's playback endpoints the default output, for the console,
//! multimedia and communications roles, which is what Sound settings does. The tray calls it
//! only when the person clicks one of this PC's outputs; tests replace the bridge and never
//! reach it.

/// Only a render endpoint id as the service reports it ("{0.0.0.00000000}.{guid}") is accepted,
/// so the webview can't hand Windows anything else.
pub fn valid_endpoint(id: &str) -> bool {
    let Some(guid) = id.strip_prefix("{0.0.0.00000000}.{") else {
        return false;
    };
    let Some(guid) = guid.strip_suffix('}') else {
        return false;
    };
    let groups: Vec<&str> = guid.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn set(id: &str) -> Result<(), String> {
    if !valid_endpoint(id) {
        return Err("That output isn't one of this PC's speakers.".into());
    }
    platform::set(id)
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    // PolicyConfigClient and IPolicyConfig: the interface Sound settings and the volume mixer use
    // to change the default endpoint. Windows has no documented equivalent.
    const CLSID_POLICY_CONFIG_CLIENT: Guid =
        Guid(0x870a_f99c, 0x171d, 0x4f9e, [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9]);
    const IID_POLICY_CONFIG: Guid =
        Guid(0xf867_9f50, 0x850a, 0x41cf, [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8]);
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_ALL: u32 = 0x17;
    // ERole: eConsole, eMultimedia, eCommunications.
    const ROLES: [u32; 3] = [0, 1, 2];

    #[repr(C)]
    struct PolicyConfigVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat, GetProcessingPeriod,
        // SetProcessingPeriod, GetShareMode, SetShareMode, GetPropertyValue, SetPropertyValue.
        _unused: [usize; 10],
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, mode: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            context: u32,
            iid: *const Guid,
            object: *mut *mut c_void,
        ) -> i32;
    }

    pub fn set(id: &str) -> Result<(), String> {
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        // A thread of its own, so COM's apartment here never meets the webview's.
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED) < 0 {
                return Err("Windows couldn't prepare to change the output.".to_string());
            }
            let mut object: *mut c_void = std::ptr::null_mut();
            let created = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_POLICY_CONFIG,
                &mut object,
            );
            let result = if created < 0 || object.is_null() {
                Err("Windows didn't offer a way to change the output. Choose it in Sound settings.".to_string())
            } else {
                let vtbl = *(object as *const *const PolicyConfigVtbl);
                let mut result = Ok(());
                for role in ROLES {
                    if ((*vtbl).set_default_endpoint)(object, wide.as_ptr(), role) < 0 {
                        result = Err("Windows didn't switch this PC's output. Try again, or choose it in Sound settings.".to_string());
                        break;
                    }
                }
                ((*vtbl).release)(object);
                result
            };
            CoUninitialize();
            result
        })
        .join()
        .map_err(|_| "Windows didn't switch this PC's output.".to_string())?
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn set(_id: &str) -> Result<(), String> {
        Err("Only Windows can change this PC's output.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::valid_endpoint;

    #[test]
    fn only_render_endpoint_ids_reach_windows() {
        assert!(valid_endpoint("{0.0.0.00000000}.{6f1b0a3e-2c4d-4e5f-8a9b-0c1d2e3f4a5b}"));
        assert!(!valid_endpoint("{0.0.1.00000000}.{6f1b0a3e-2c4d-4e5f-8a9b-0c1d2e3f4a5b}"), "a capture endpoint");
        assert!(!valid_endpoint("speakers"));
        assert!(!valid_endpoint("{0.0.0.00000000}.{6f1b0a3e-2c4d-4e5f-8a9b-0c1d2e3f4a5}"));
        assert!(!valid_endpoint("{0.0.0.00000000}.{6f1b0a3e-2c4d-4e5f-8a9b-0c1d2e3f4a5b}\\..\\x"));
        assert!(!valid_endpoint(""));
    }
}
