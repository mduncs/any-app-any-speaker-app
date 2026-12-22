//! Read-only process identity queries. Never launch or alter an app.
use std::path::{Path, PathBuf};

/// Unbundled processes keep their temporary identity but display their executable.
/// Query by PID on both platforms, without changing the backend's identity rules.
pub fn display_name(app: &audio_types::AppInfo) -> String {
    if !app.id.0.starts_with("pid:") {
        return app.display_name.clone();
    }
    app.id
        .0
        .strip_prefix("pid:")
        .and_then(|pid| pid.parse().ok())
        .and_then(executable)
        .or_else(|| app.pids.iter().find_map(|pid| executable(*pid)))
        .as_deref()
        .and_then(executable_name)
        .unwrap_or_else(|| app.display_name.trim_end_matches(" (temporary)").to_owned())
}

fn executable_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    #[cfg(windows)]
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Exclude playback from every instance of this executable, even when renamed.
pub fn is_own_app(app: &audio_types::AppInfo) -> bool {
    if crate::is_own_playback(&app.id.0) {
        return true;
    }
    let Ok(own) = std::env::current_exe() else {
        return app.pids.contains(&std::process::id());
    };
    same_executable(&own, Path::new(&app.id.0))
        || app.pids.iter().any(|pid| {
            *pid == std::process::id()
                || executable(*pid).is_some_and(|path| same_executable(&own, &path))
        })
}

fn same_executable(left: &Path, right: &Path) -> bool {
    // OS process queries already resolve executable paths. Compare those paths
    // without opening every app's drive or waiting on filesystem enumeration.
    #[cfg(windows)]
    {
        let left = left.to_string_lossy().replace('/', "\\");
        let right = right.to_string_lossy().replace('/', "\\");
        left.strip_prefix(r"\\?\")
            .unwrap_or(&left)
            .eq_ignore_ascii_case(right.strip_prefix(r"\\?\").unwrap_or(&right))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

#[cfg(windows)]
fn executable(pid: u32) -> Option<PathBuf> {
    use std::{ffi::c_void, os::windows::ffi::OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            path: *mut u16,
            len: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    // SAFETY: query-only handle and a writable, length-bounded UTF-16 buffer.
    unsafe {
        let process = OpenProcess(0x1000, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| std::ffi::OsString::from_wide(&path[..len as usize]).into())
    }
}

#[cfg(target_os = "macos")]
fn executable(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    #[link(name = "proc")]
    extern "C" {
        fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    }
    let mut path = vec![0u8; 4096];
    // SAFETY: read-only libproc query with a writable PROC_PIDPATHINFO_MAXSIZE buffer.
    let len = unsafe {
        proc_pidpath(
            i32::try_from(pid).ok()?,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    if len <= 0 {
        return None;
    }
    path.truncate(path.iter().position(|b| *b == 0)?);
    Some(std::ffi::OsString::from_vec(path).into())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn executable(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// Process birth times prevent a temporary PID from silently acquiring a new owner.
pub fn generation(id: &str) -> Option<u128> {
    let pid = id
        .strip_prefix("pid:")?
        .parse::<u32>()
        .ok()
        .filter(|p| *p > 0)?;
    native_generation(pid)
}
#[cfg(windows)]
fn native_generation(pid: u32) -> Option<u128> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    // SAFETY: query-only process handle, valid writable FILETIME buffers; close
    // exactly the handle opened here. Never terminate or alter any process.
    unsafe {
        let process = OpenProcess(0x1000, 0, pid);
        if process.is_null() {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        let ok = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        CloseHandle(process);
        (ok != 0).then_some(((created.high as u128) << 32) | created.low as u128)
    }
}
#[cfg(target_os = "macos")]
fn native_generation(pid: u32) -> Option<u128> {
    mac::generation(pid)
}
// Compile the macOS ABI and parsing paths during the Windows compatibility check.
#[cfg(any(target_os = "macos", feature = "macos-compat-check"))]
pub mod mac {
    pub fn generation(pid: u32) -> Option<u128> {
        #[cfg(target_os = "macos")]
        #[link(name = "proc")]
        extern "C" {
            fn proc_pidinfo(
                pid: i32,
                flavor: i32,
                arg: u64,
                buffer: *mut std::ffi::c_void,
                size: i32,
            ) -> i32;
        }
        // Windows feature checks use an ABI-identical stub, never link libproc.
        #[cfg(not(target_os = "macos"))]
        unsafe extern "C" fn proc_pidinfo(
            _pid: i32,
            _flavor: i32,
            _arg: u64,
            _buffer: *mut std::ffi::c_void,
            _size: i32,
        ) -> i32 {
            0
        }
        // PROC_PIDTBSDINFO has 120 bytes before its two u64 birth-time fields.
        // ABI reference: Apple xnu bsd/sys/proc_info.h, struct proc_bsdinfo.
        let mut info = [0u64; 17];
        // SAFETY: aligned 136-byte buffer for the documented read-only proc query.
        let size = unsafe {
            proc_pidinfo(
                i32::try_from(pid).ok()?,
                3,
                0,
                info.as_mut_ptr().cast(),
                136,
            )
        };
        (size == 136).then_some((info[15] as u128) * 1_000_000 + info[16] as u128)
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
fn native_generation(_pid: u32) -> Option<u128> {
    None
}
#[cfg(test)]
mod tests {
    #[test]
    fn temporary_identity_displays_executable_without_changing_stable_names() {
        let mut app = audio_types::AppInfo {
            id: audio_types::AppId(format!("pid:{}", std::process::id())),
            display_name: "Process 1 (temporary)".into(),
            pids: vec![std::process::id()],
            is_playing: true,
        };
        let expected = super::executable_name(&std::env::current_exe().unwrap()).unwrap();
        assert_eq!(super::display_name(&app), expected);
        assert!(app.id.0.starts_with("pid:"));
        app.pids.clear();
        assert_eq!(super::display_name(&app), expected);
        app.id = audio_types::AppId("pid:4294967295".into());
        assert_eq!(super::display_name(&app), "Process 1");
        app.id = audio_types::AppId("org.example.app".into());
        app.display_name = "Friendly app".into();
        assert_eq!(super::display_name(&app), "Friendly app");
        assert_eq!(
            super::executable_name(std::path::Path::new("/usr/local/bin/mpv")).as_deref(),
            Some("mpv")
        );
        assert_eq!(
            super::executable_name(std::path::Path::new("/usr/local/bin/audio-helper"))
                .as_deref(),
            Some("audio-helper")
        );
    }

    #[test]
    fn executable_identity_child() {
        if std::env::var_os("ROUTE_CONTROL_IDENTITY_CHILD").is_some() {
            // The parent holds stdin open while querying this test process.
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new());
        }
    }

    #[test]
    fn another_instance_is_excluded_by_executable_not_display_name() {
        use audio_types::{AppId, AppInfo};
        use std::process::{Command, Stdio};
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "process::tests::executable_identity_child"])
            .env("ROUTE_CONTROL_IDENTITY_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = Child(command.spawn().unwrap());
        let mut app = AppInfo {
            id: AppId(format!("pid:{}", child.0.id())),
            display_name: "Some other friendly name".into(),
            pids: vec![child.0.id()],
            is_playing: true,
        };
        assert!(super::is_own_app(&app));
        app.pids = vec![std::process::id()];
        assert!(super::is_own_app(&app));
        app.pids.clear();
        app.id = AppId(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
        assert!(
            super::is_own_app(&app),
            "executable paths work without PIDs too"
        );
        app.id = AppId("unrelated.app".into());
        app.display_name = "audio-routed".into();
        app.pids.clear();
        assert!(
            !super::is_own_app(&app),
            "a display name is not executable identity"
        );
        assert!(super::executable(u32::MAX).is_none());
    }

    #[test]
    fn birth_time_is_stable_and_invalid_pids_fail_closed() {
        let id = format!("pid:{}", std::process::id());
        let first = super::generation(&id);
        #[cfg(any(windows, target_os = "macos"))]
        assert!(first.is_some());
        assert_eq!(first, super::generation(&id));
        assert_eq!(super::generation("pid:0"), None);
        assert_eq!(super::generation("pid:4294967295"), None);
    }
}
