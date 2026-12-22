//! V17: "Open at login", off until the person turns it on. On is the same Startup-folder shortcut
//! `ops/windows/install.ps1 -StartAtLogin` makes ("Any App, Any Speaker.lnk" pointing at the tray);
//! off removes it. The tray calls this only from its settings switch; tests replace the bridge.
use std::path::{Path, PathBuf};

pub const SHORTCUT: &str = "Any App, Any Speaker.lnk";

pub fn shortcut_in(startup: &Path) -> PathBuf {
    startup.join(SHORTCUT)
}

/// Whether the tray opens at login: the shortcut exists, whoever made it.
pub fn status() -> bool {
    platform::startup_folder().is_some_and(|folder| shortcut_in(&folder).is_file())
}

pub fn set(on: bool) -> Result<bool, String> {
    let folder = platform::startup_folder().ok_or("Windows didn't say where its Startup folder is.")?;
    let shortcut = shortcut_in(&folder);
    if on {
        let tray = std::env::current_exe().map_err(|_| "The app's location couldn't be found.")?;
        platform::create_shortcut(&shortcut, &tray)?;
    } else if shortcut.is_file() {
        std::fs::remove_file(&shortcut).map_err(|_| "Windows didn't remove the app from Startup. Remove its shortcut from the Startup folder.")?;
    }
    Ok(status())
}

#[cfg(windows)]
mod platform {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, path::PathBuf};

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    const FOLDERID_STARTUP: Guid = Guid(0xb97d_20bb, 0xf46a, 0x4c97, [0xba, 0x10, 0x5e, 0x36, 0x08, 0x43, 0x08, 0x54]);
    const CLSID_SHELL_LINK: Guid = Guid(0x0002_1401, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_SHELL_LINK_W: Guid = Guid(0x0002_14f9, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    const IID_PERSIST_FILE: Guid = Guid(0x0000_010b, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;

    #[repr(C)]
    struct Unknown {
        query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        _add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    #[repr(C)]
    struct ShellLinkVtbl {
        unknown: Unknown,
        // GetPath, GetIDList, SetIDList, GetDescription, SetDescription, GetWorkingDirectory.
        _before_working_directory: [usize; 6],
        set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        // GetArguments, SetArguments, GetHotkey, SetHotkey, GetShowCmd, SetShowCmd,
        // GetIconLocation, SetIconLocation, SetRelativePath, Resolve.
        _before_path: [usize; 10],
        set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    }
    #[repr(C)]
    struct PersistFileVtbl {
        unknown: Unknown,
        // GetClassID, IsDirty, Load.
        _before_save: [usize; 3],
        save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, mode: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(memory: *mut c_void);
        fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, context: u32, iid: *const Guid, object: *mut *mut c_void) -> i32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut c_void, path: *mut *mut u16) -> i32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub fn startup_folder() -> Option<PathBuf> {
        unsafe {
            let mut raw: *mut u16 = std::ptr::null_mut();
            if SHGetKnownFolderPath(&FOLDERID_STARTUP, 0, std::ptr::null_mut(), &mut raw) < 0 || raw.is_null() {
                if !raw.is_null() {
                    CoTaskMemFree(raw.cast());
                }
                return None;
            }
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
            CoTaskMemFree(raw.cast());
            Some(PathBuf::from(path))
        }
    }

    pub fn create_shortcut(shortcut: &Path, tray: &Path) -> Result<(), String> {
        let (link, target) = (wide(shortcut), wide(tray));
        let folder = wide(tray.parent().unwrap_or(tray));
        // A thread of its own, so COM's apartment here never meets the webview's.
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED) < 0 {
                return Err("Windows couldn't prepare to add the app to Startup.".to_string());
            }
            let failed = || "Windows didn't add the app to Startup. Try again.".to_string();
            let mut object: *mut c_void = std::ptr::null_mut();
            let result = if CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_SHELL_LINK_W, &mut object) < 0 || object.is_null() {
                Err(failed())
            } else {
                let link_vtbl = *(object as *const *const ShellLinkVtbl);
                let mut result = if ((*link_vtbl).set_path)(object, target.as_ptr()) < 0
                    || ((*link_vtbl).set_working_directory)(object, folder.as_ptr()) < 0
                {
                    Err(failed())
                } else {
                    Ok(())
                };
                if result.is_ok() {
                    let mut file: *mut c_void = std::ptr::null_mut();
                    if ((*link_vtbl).unknown.query_interface)(object, &IID_PERSIST_FILE, &mut file) < 0 || file.is_null() {
                        result = Err(failed());
                    } else {
                        let file_vtbl = *(file as *const *const PersistFileVtbl);
                        if ((*file_vtbl).save)(file, link.as_ptr(), 1) < 0 {
                            result = Err(failed());
                        }
                        ((*file_vtbl).unknown.release)(file);
                    }
                }
                ((*link_vtbl).unknown.release)(object);
                result
            };
            CoUninitialize();
            result
        })
        .join()
        .map_err(|_| "Windows didn't add the app to Startup.".to_string())?
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::{Path, PathBuf};
    pub fn startup_folder() -> Option<PathBuf> {
        None
    }
    pub fn create_shortcut(_shortcut: &Path, _tray: &Path) -> Result<(), String> {
        Err("Only Windows has a Startup folder.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortcut_is_the_one_the_installer_makes() {
        let folder = Path::new("Startup");
        assert_eq!(shortcut_in(folder), folder.join("Any App, Any Speaker.lnk"));
    }
}
