// Adapted from AudioNet (MIT), crates/audionet-wasapi/src/com.rs. See third_party/audionet/LICENSE.
// Adapted from AudioNet (MIT), crates/audionet-wasapi/src/enumerate.rs. See third_party/audionet/LICENSE.
// Adapted from AudioNet (MIT), crates/audionet-wasapi/src/capture.rs. See third_party/audionet/LICENSE.
use audio_types::*;
use std::{collections::BTreeMap, marker::PhantomData};
use windows::{
    core::{w, Interface, HSTRING, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE},
        Media::Audio::*,
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            Com::{
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc, PROPVARIANT},
                *,
            },
            Diagnostics::ToolHelp::*,
            Threading::*,
        },
    },
};

pub(crate) fn error(what: &str, e: windows::core::Error) -> BackendError {
    let detail = match e.code() {
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED => {
            "The audio device disconnected or changed. Choose an available output and reconnect."
                .into()
        }
        AUDCLNT_E_SERVICE_NOT_RUNNING => "The Windows audio service is not running.".into(),
        _ => format!("{} ({:08X})", e.message(), e.code().0 as u32),
    };
    BackendError::Os(format!("Could not {what}: {detail}"))
}
pub(crate) struct Com(PhantomData<*const ()>);
pub(crate) fn app_error(app: &AppId, error: BackendError) -> BackendError {
    match error {
        BackendError::Notice(_) | BackendError::App(_, _) => error,
        _ => BackendError::App(app.clone(), error.to_string()),
    }
}
impl Com {
    pub fn enter() -> Result<Self, BackendError> {
        // SAFETY: per-thread initialization, balanced by Drop. All interfaces drop first.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // Workers always own fresh MTA threads; callers should never need apartment fallback.
        if hr == RPC_E_CHANGED_MODE {
            return Err(BackendError::Os("Audio needs an MTA worker thread.".into()));
        }
        hr.ok().map_err(|e| error("initialize Windows audio", e))?;
        Ok(Self(PhantomData))
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}
pub(crate) struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
pub(crate) struct Mmcss(HANDLE);
impl Mmcss {
    pub fn enter() -> Result<Self, BackendError> {
        let mut index = 0;
        // SAFETY: documented task name; registration is undone on this same worker.
        unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) }
            .map(Self)
            .map_err(|e| error("schedule the Pro Audio thread", e))
    }
}
impl Drop for Mmcss {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}
pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator, BackendError> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| error("list audio devices", e))
}
pub(crate) unsafe fn take_string(p: PWSTR) -> String {
    let result = if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string() }.unwrap_or_default()
    };
    unsafe { CoTaskMemFree(Some(p.0.cast())) };
    result
}
pub(crate) fn device_id(d: &IMMDevice) -> Result<String, BackendError> {
    unsafe { d.GetId().map(|p| take_string(p)) }.map_err(|e| error("read the output identifier", e))
}
pub(crate) fn outputs() -> Result<Vec<OutputInfo>, BackendError> {
    endpoints(eRender)
}
pub(crate) fn inputs() -> Result<Vec<InputInfo>, BackendError> {
    // Property-store reads only. In particular, do not activate a microphone
    // or open its audio meter just to list it.
    Ok(endpoints(eCapture)?
        .into_iter()
        .map(|d| InputInfo {
            id: InputId(d.id.0),
            display_name: d.display_name,
            is_default: d.is_default,
            sample_rate: d.sample_rate,
            channels: d.channels,
        })
        .collect())
}
fn capture_source(lower: &str, is_virtual: bool, form: Option<u32>) -> bool {
    // "Steam Streaming" matches both a render sink and a microphone.
    // Only on eCapture, trust the driver's microphone/headset role, never
    // a mix/loopback label. This does not change render or mute selection.
    let mic = form.is_some_and(|n| n == Microphone.0 as u32 || n == Headset.0 as u32);
    (!is_virtual || mic)
        && !["stereo mix", "wave out mix", "what u hear", "loopback"]
            .iter()
            .any(|s| lower.contains(s))
}
fn endpoints(flow: EDataFlow) -> Result<Vec<OutputInfo>, BackendError> {
    let en = enumerator()?;
    let default = unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|d| device_id(&d).ok());
    let devices = unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| error("list outputs", e))?;
    let mut result = Vec::new();
    for i in 0..unsafe { devices.GetCount() }.map_err(|e| error("count outputs", e))? {
        let device = unsafe { devices.Item(i) }.map_err(|e| error("read an output", e))?;
        let id = device_id(&device)?;
        let store = unsafe { device.OpenPropertyStore(STGM_READ) }
            .map_err(|e| error("read the output name", e))?;
        let mut name = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }
            .map_err(|e| error("read the output name", e))?;
        let display_name = unsafe { PropVariantToStringAlloc(&name).map(|p| take_string(p)) }
            .unwrap_or_else(|_| id.clone());
        let _ = unsafe { PropVariantClear(&mut name) };
        let mut fmt: PROPVARIANT = unsafe { store.GetValue(&PKEY_AudioEngine_DeviceFormat) }
            .map_err(|e| error("read the output format", e))?;
        // VT_BLOB is checked before reading its active union member.
        let (sample_rate, channels) = unsafe {
            if fmt.Anonymous.Anonymous.vt == windows::Win32::System::Variant::VT_BLOB {
                let b = fmt.Anonymous.Anonymous.Anonymous.blob;
                if b.cbSize >= 8 && !b.pBlobData.is_null() {
                    let bytes = std::slice::from_raw_parts(b.pBlobData, b.cbSize as usize);
                    (
                        u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                        u16::from_le_bytes(bytes[2..4].try_into().unwrap()),
                    )
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            }
        };
        let _ = unsafe { PropVariantClear(&mut fmt) };
        let lower = display_name.to_lowercase();
        let is_virtual = [
            "steam streaming",
            "virtual",
            "vb-audio",
            "voicemeeter",
            "cable input",
            "cable-in",
            "ndi",
        ]
        .iter()
        .any(|s| lower.contains(s));
        if flow == eCapture {
            let mut form = None;
            if is_virtual {
                if let Ok(mut property) = unsafe { store.GetValue(&PKEY_AudioEndpoint_FormFactor) }
                {
                    // SAFETY: only read the active unsigned 32-bit union field.
                    unsafe {
                        if property.Anonymous.Anonymous.vt
                            == windows::Win32::System::Variant::VT_UI4
                        {
                            form = Some(property.Anonymous.Anonymous.Anonymous.ulVal);
                        }
                        let _ = PropVariantClear(&mut property);
                    }
                }
            }
            if !capture_source(&lower, is_virtual, form) {
                continue;
            }
        }
        result.push(OutputInfo {
            is_default: default.as_ref() == Some(&id),
            id: OutputId(id),
            display_name,
            is_virtual,
            sample_rate,
            channels,
        });
    }
    Ok(result)
}

// Remove only complete numeric app-version directory segments, preserving the
// parent install location and filename. Old journal identities use this too.
pub(crate) fn normalize_app(path: &str) -> AppId {
    AppId(
        path.replace('/', "\\")
            .to_lowercase()
            .split('\\')
            .filter(|segment| {
                !segment.strip_prefix("app-").is_some_and(|version| {
                    !version.is_empty()
                        && version.split('.').all(|part| {
                            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
                        })
                })
            })
            .collect::<Vec<_>>()
            .join("\\"),
    )
}
pub(crate) fn exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let process =
        Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&path[..len as usize]))
}
pub(crate) fn exe(pid: u32) -> Option<AppId> {
    exe_path(pid).map(|path| normalize_app(&path))
}
fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }.ok()?;
    let query = |key: &str| {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        if unsafe {
            VerQueryValueW(
                data.as_ptr().cast(),
                &HSTRING::from(key),
                &mut ptr,
                &mut len,
            )
        }
        .as_bool()
            && !ptr.is_null()
        {
            Some((ptr, len as usize))
        } else {
            None
        }
    };
    let (translations, len) = query(r"\VarFileInfo\Translation")?;
    // Translation is a sequence of WORD language/codepage pairs (length bytes).
    let translations = unsafe { std::slice::from_raw_parts(translations.cast::<u16>(), len / 2) };
    for pair in translations.chunks_exact(2) {
        if let Some((ptr, len)) = query(&format!(
            r"\StringFileInfo\{:04x}{:04x}\FileDescription",
            pair[0], pair[1]
        )) {
            let text = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len) };
            let text = String::from_utf16_lossy(text)
                .trim_end_matches('\0')
                .trim()
                .to_owned();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}
pub(crate) fn display_name(pid: u32, app: &AppId) -> String {
    exe_path(pid)
        .as_deref()
        .and_then(file_description)
        .unwrap_or_else(|| {
            app.0
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&app.0)
                .trim_end_matches(".exe")
                .into()
        })
}
pub(crate) fn process_tree() -> BTreeMap<u32, u32> {
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return BTreeMap::new();
    };
    let snap = Handle(snap);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut result = BTreeMap::new();
    if unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok() {
        loop {
            result.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if unsafe { Process32NextW(snap.0, &mut entry) }.is_err() {
                break;
            }
        }
    }
    result
}
pub(crate) fn descendant(mut pid: u32, ancestor: u32, tree: &BTreeMap<u32, u32>) -> bool {
    for _ in 0..tree.len() + 1 {
        if pid == ancestor {
            return true;
        }
        match tree.get(&pid) {
            Some(&p) if p != pid && p != 0 => pid = p,
            _ => break,
        }
    }
    false
}
pub(crate) struct Session {
    pub id: String,
    pub key: String,
    pub endpoint: String,
    pub app: AppId,
    pub pid: u32,
    pub control: IAudioSessionControl2,
    pub volume: ISimpleAudioVolume,
}
pub(crate) fn sessions() -> Result<Vec<Session>, BackendError> {
    let en = enumerator()?;
    let endpoints = unsafe { en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(|e| error("list app audio endpoints", e))?;
    let mut result = Vec::new();
    for i in 0..unsafe { endpoints.GetCount() }.map_err(|e| error("count app endpoints", e))? {
        let Ok(d) = (unsafe { endpoints.Item(i) }) else {
            continue;
        };
        let Ok(manager): windows::core::Result<IAudioSessionManager2> =
            (unsafe { d.Activate(CLSCTX_ALL, None) })
        else {
            continue;
        };
        let Ok(list) = (unsafe { manager.GetSessionEnumerator() }) else {
            continue;
        };
        for j in 0..unsafe { list.GetCount() }.unwrap_or(0) {
            let Ok(c) = (unsafe { list.GetSession(j) }) else {
                continue;
            };
            let Ok(control) = c.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = (unsafe { control.GetProcessId() }) else {
                continue;
            };
            let Some(app) = exe(pid) else { continue };
            let Ok(volume) = c.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let Ok(id) = (unsafe { control.GetSessionInstanceIdentifier() }) else {
                continue;
            };
            let key = unsafe { control.GetSessionIdentifier().map(|p| take_string(p)) }
                .map_err(|e| error("read the persistent app session", e))?;
            result.push(Session {
                id: unsafe { take_string(id) },
                key,
                endpoint: device_id(&d)?,
                app,
                pid,
                control,
                volume,
            });
        }
    }
    Ok(result)
}
pub(crate) fn apps(sessions: &[Session]) -> Vec<AppInfo> {
    let mut apps: BTreeMap<AppId, AppInfo> = BTreeMap::new();
    for s in sessions {
        let app = apps.entry(s.app.clone()).or_insert_with(|| AppInfo {
            display_name: display_name(s.pid, &s.app),
            id: s.app.clone(),
            pids: Vec::new(),
            is_playing: false,
        });
        if !app.pids.contains(&s.pid) {
            app.pids.push(s.pid);
        }
    }
    apps.into_values().collect()
}
pub(crate) fn get_device(id: &OutputId) -> Result<IMMDevice, BackendError> {
    unsafe { enumerator()?.GetDevice(&HSTRING::from(&id.0)) }
        .map_err(|_| BackendError::OutputNotFound(id.clone()))
}
pub(crate) fn get_input(id: &InputId) -> Result<IMMDevice, BackendError> {
    if !inputs()?.iter().any(|i| i.id == *id) {
        return Err(BackendError::Os(
            "The chosen audio input is no longer available.".into(),
        ));
    }
    unsafe { enumerator()?.GetDevice(&HSTRING::from(&id.0)) }
        .map_err(|_| BackendError::Os("The chosen audio input disconnected.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_roles_disambiguate_streaming_microphones_from_playback() {
        let mic = Some(Microphone.0 as u32);
        assert!(capture_source("steam streaming microphone", true, mic));
        assert!(capture_source("headset", true, Some(Headset.0 as u32)));
        assert!(capture_source("line in", false, None));
        assert!(!capture_source("virtual cable", true, None));
        assert!(!capture_source(
            "virtual speakers",
            true,
            Some(Speakers.0 as u32)
        ));
        assert!(!capture_source("loopback microphone", true, mic));
        assert!(!capture_source("stereo mix", false, mic));
    }
    #[test]
    fn version_segments_change_identity_without_changing_names() {
        assert_eq!(
            normalize_app(r"C:\Discord\app-1.0.9248\Discord.exe"),
            AppId(r"c:\discord\discord.exe".into())
        );
        assert_eq!(
            normalize_app("C:/Discord/app-1.0.9999/Discord.exe"),
            normalize_app(r"C:\Discord\app-1.0.9248\Discord.exe")
        );
        assert_eq!(
            normalize_app(r"c:\app-tools\app-1.beta\app-1..2\app-\tool.exe"),
            AppId(r"c:\app-tools\app-1.beta\app-1..2\app-\tool.exe".into())
        );
        assert_eq!(
            display_name(u32::MAX, &AppId(r"c:\discord\discord.exe".into())),
            "discord"
        );
    }
}
