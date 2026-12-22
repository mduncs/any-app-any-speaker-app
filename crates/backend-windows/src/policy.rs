// ABI and endpoint packing adapted from EarTrumpet 2.3.0.0 (MIT),
// EarTrumpet/Interop/MMDeviceAPI/IAudioPolicyConfigFactoryVariantFor21H2.cs and
// EarTrumpet/DataModel/WindowsAudio/Internal/AudioPolicyConfigService.cs.
// See THIRD-PARTY-NOTICES.md. No global-default or clear-all method is exposed.
use crate::platform::error;
use audio_types::BackendError;
use std::ffi::c_void;
use windows::core::{IUnknown, Interface, GUID, HRESULT, HSTRING};

windows_link::link!("api-ms-win-core-winrt-l1-1-0.dll" "system" fn RoGetActivationFactory(name: *mut c_void, iid: *const GUID, result: *mut *mut c_void) -> HRESULT);

pub(crate) struct Policy(IUnknown);
impl Policy {
    pub fn new() -> Result<Self, BackendError> {
        Self::activate().map(|(policy, _)| policy)
    }
    pub fn activate() -> Result<(Self, GUID), BackendError> {
        let name = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
        // Both layouts have IInspectable (6 slots), then 19 unused methods.
        // Prefer the 21H2+ IID; QueryInterface/activation rejects unsupported IIDs.
        for iid in [
            GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324),
            GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258),
        ] {
            let mut raw = std::ptr::null_mut();
            let hr =
                unsafe { RoGetActivationFactory(std::mem::transmute_copy(&name), &iid, &mut raw) };
            if hr.is_ok() && !raw.is_null() {
                return Ok((Self(unsafe { IUnknown::from_raw(raw) }), iid));
            }
        }
        Err(BackendError::Os("This Windows build does not provide per-app output routing. The app is still also playing on this PC.".into()))
    }
    pub fn get(&self, pid: u32, role: i32) -> Result<String, BackendError> {
        type Get =
            unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut *mut c_void) -> HRESULT;
        let mut value = std::ptr::null_mut();
        // SAFETY: the verified interface ABI has GetPersistedDefaultAudioEndpoint
        // at slot 26. The returned HSTRING is owned by the caller.
        let get: Get = unsafe { std::mem::transmute(self.slot(26)) };
        unsafe { get(self.0.as_raw(), pid, 0, role, &mut value) }
            .ok()
            .map_err(|e| error("read the app's earlier output", e))?;
        let value: HSTRING = unsafe { std::mem::transmute(value) };
        Ok(value.to_string_lossy())
    }
    pub fn set(&self, pid: u32, role: i32, packed: &str) -> Result<(), BackendError> {
        type Set = unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> HRESULT;
        let value = HSTRING::from(packed);
        let set: Set = unsafe { std::mem::transmute(self.slot(25)) };
        unsafe {
            set(
                self.0.as_raw(),
                pid,
                0,
                role,
                std::mem::transmute_copy(&value),
            )
        }
        .ok()
        .map_err(|e| error("change the app's output", e))
    }
    unsafe fn slot(&self, index: usize) -> *const c_void {
        unsafe { *(*(self.0.as_raw() as *const *const *const c_void)).add(index) }
    }
}
pub(crate) fn pack(endpoint: &str) -> String {
    format!(r"\\?\SWD#MMDEVAPI#{endpoint}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}")
}
