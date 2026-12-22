//! Resolve executable paths to app bundles without launching or activating apps.
use audio_types::AppId;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSBundle, NSString};
#[cfg(target_os = "macos")]
use std::ffi::{c_int, c_void, CStr};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(crate) struct Resolved {
    pub id: AppId,
    pub name: String,
    /// True when the process cannot safely be associated with an app identity.
    pub ambiguous: bool,
    pub app_path: Option<PathBuf>,
}

/// A PID alone is not an identity: Darwin can reuse it between refreshes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartTime(pub u64, pub u64);

#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<u32, Owner>,
    objects: BTreeMap<u32, u32>,
}
struct Owner {
    object: u32,
    start: StartTime,
    bundle: String,
    resolved: Resolved,
    checked: Instant,
}
impl Cache {
    /// Negative-only fast path. Avoid a synchronous Core Audio round trip
    /// to read a nonmember's PID, but still verify its process lifetime
    /// every poll. Never use this index to *add* an object to a tap.
    pub fn skip_foreign(
        &self,
        object: u32,
        app: &AppId,
        now: Instant,
        read_start: impl FnOnce(u32) -> Option<StartTime>,
    ) -> Option<u32> {
        let &pid = self.objects.get(&object)?;
        let start = self.entries.get(&pid)?.start;
        (self.unrelated(object, pid, Some(start), app, now) && read_start(pid) == Some(start))
            .then_some(pid)
    }

    /// A short negative cache only for *other* apps. This never supplies
    /// membership. Re-read each selected or ambiguous client's bundle, and
    /// every newly seen object, every pass. Misses do not extend the window.
    pub fn unrelated(
        &self,
        object: u32,
        pid: u32,
        start: Option<StartTime>,
        app: &AppId,
        now: Instant,
    ) -> bool {
        self.entries.get(&pid).is_some_and(|owner| {
            owner.object == object
                && Some(owner.start) == start
                && &owner.resolved.id != app
                && !owner.resolved.ambiguous
                && !owner.bundle.is_empty()
                && !shared_helper(&owner.bundle)
                && now.saturating_duration_since(owner.checked) < Duration::from_millis(200)
        })
    }
    pub fn get_or_resolve(
        &mut self,
        object: u32,
        pid: u32,
        start: Option<StartTime>,
        bundle: &str,
        resolve: impl FnOnce() -> Resolved,
    ) -> Resolved {
        if let Some(owner) = self.entries.get_mut(&pid) {
            if owner.object == object && Some(owner.start) == start && owner.bundle == bundle {
                owner.checked = Instant::now();
                return owner.resolved.clone();
            }
        }
        let resolved = resolve();
        // A denied/failed start-time read must never trust an earlier PID owner.
        self.entries.remove(&pid);
        if let Some(start) = start {
            self.objects.insert(object, pid);
            self.entries.insert(
                pid,
                Owner {
                    object,
                    start,
                    bundle: bundle.into(),
                    resolved: resolved.clone(),
                    checked: Instant::now(),
                },
            );
        }
        resolved
    }
    pub fn retain(&mut self, pids: &[u32]) {
        self.entries.retain(|pid, _| pids.contains(pid));
        self.objects
            .retain(|object, pid| self.entries.get(pid).is_some_and(|e| e.object == *object));
    }
}

// ABI for PROC_PIDTBSDINFO (3), including the two process-start timeval fields.
// Layout reference: Apple's bsd/sys/proc_info.h.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcBsdInfo {
    flags: u32,
    status: u32,
    xstatus: u32,
    pid: u32,
    ppid: u32,
    uid: u32,
    gid: u32,
    ruid: u32,
    rgid: u32,
    svuid: u32,
    svgid: u32,
    reserved: u32,
    comm: [u8; 16],
    name: [u8; 32],
    nfiles: u32,
    pgid: u32,
    jobc: u32,
    tdev: u32,
    tpgid: u32,
    nice: i32,
    start_seconds: u64,
    start_micros: u64,
}

#[cfg(target_os = "macos")]
pub(crate) fn start_time(pid: u32) -> Option<StartTime> {
    let mut info = std::mem::MaybeUninit::<ProcBsdInfo>::uninit();
    let size = std::mem::size_of::<ProcBsdInfo>() as c_int;
    let n = unsafe {
        proc_pidinfo(
            c_int::try_from(pid).ok()?,
            3,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.pid == pid).then_some(StartTime(info.start_seconds, info.start_micros))
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcBsdShortInfo {
    pid: u32,
    ppid: u32,
    pgid: u32,
    status: u32,
    comm: [u8; 16],
    flags: u32,
    uid: u32,
    gid: u32,
    ruid: u32,
    rgid: u32,
    svuid: u32,
    svgid: u32,
    rfu: u32,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int)
        -> c_int;
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

#[cfg(target_os = "macos")]
fn process_path(pid: u32) -> Option<PathBuf> {
    let pid = c_int::try_from(pid).ok()?;
    let mut buf = [0u8; 4096]; // PROC_PIDPATHINFO_MAXSIZE
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    let cstr = CStr::from_bytes_until_nul(&buf).ok()?;
    Some(PathBuf::from(cstr.to_str().ok()?))
}

#[cfg(target_os = "macos")]
fn parent_pid(pid: u32) -> Option<u32> {
    let mut info = std::mem::MaybeUninit::<ProcBsdShortInfo>::uninit();
    let size = std::mem::size_of::<ProcBsdShortInfo>() as c_int;
    let n = unsafe {
        proc_pidinfo(
            c_int::try_from(pid).ok()?,
            13,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.pid == pid && info.ppid > 1 && info.ppid != pid).then_some(info.ppid)
}

// A nested helper's outermost app is its owner; never mistake the helper .app
// for a separate app. Component boundaries prevent matching '.app' in a name.
fn outer_app(path: &Path) -> Option<PathBuf> {
    let mut result = PathBuf::new();
    for component in path.components() {
        result.push(component.as_os_str());
        if component.as_os_str().to_str()?.ends_with(".app") {
            return Some(result);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn bundle_info(path: &Path) -> Option<AppBundle> {
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(path.to_str()?))?;
    let id = bundle.bundleIdentifier()?.to_string();
    if id.is_empty() {
        return None;
    }
    let name = ["CFBundleDisplayName", "CFBundleName"]
        .iter()
        .find_map(|key| {
            bundle
                .objectForInfoDictionaryKey(&NSString::from_str(key))?
                .downcast_ref::<NSString>()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
    Some(AppBundle {
        id,
        name,
        path: path.to_owned(),
    })
}

pub(crate) fn shared_helper(bundle: &str) -> bool {
    bundle == "com.apple.WebKit" || bundle.starts_with("com.apple.WebKit.")
}

#[cfg(target_os = "macos")]
fn responsible_pid(pid: u32) -> Option<u32> {
    type Responsible = unsafe extern "C" fn(c_int) -> c_int;
    static SYMBOL: std::sync::OnceLock<Option<Responsible>> = std::sync::OnceLock::new();
    let function = SYMBOL.get_or_init(|| {
        // Darwin RTLD_DEFAULT. No hard link to private SPI: old systems may omit it.
        let pointer = unsafe {
            dlsym(
                (-2isize) as *mut c_void,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        if pointer.is_null() {
            None
        } else {
            // SPI signature is pid_t(pid_t); pid_t is a signed 32-bit int on Darwin.
            Some(unsafe { std::mem::transmute::<*mut c_void, Responsible>(pointer) })
        }
    });
    let responsible = unsafe { function.as_ref()?(c_int::try_from(pid).ok()?) };
    (responsible > 1 && responsible as u32 != pid).then_some(responsible as u32)
}

struct AppBundle {
    id: String,
    name: String,
    path: PathBuf,
}

#[cfg(target_os = "macos")]
fn process_app(pid: u32) -> Option<AppBundle> {
    process_path(pid)
        .and_then(|p| outer_app(&p))
        .and_then(|p| bundle_info(&p))
}

#[cfg(target_os = "macos")]
pub(crate) fn resolve(pid: u32, bundle: &str) -> Resolved {
    resolve_with(
        pid,
        bundle,
        || process_app(pid),
        || responsible_pid(pid).and_then(process_app),
        || parent_pid(pid).and_then(process_app),
    )
}

fn resolve_with(
    pid: u32,
    bundle: &str,
    own_app: impl FnOnce() -> Option<AppBundle>,
    responsible_app: impl FnOnce() -> Option<AppBundle>,
    parent_app: impl FnOnce() -> Option<AppBundle>,
) -> Resolved {
    // Responsibility takes priority over ancestry for launchd-hosted WebKit.
    // Missing SPI or an unresolved responsible process falls back to the parent path.
    let client = |app: &AppBundle| !shared_helper(&app.id);
    let candidate = if shared_helper(bundle) {
        responsible_app()
            .filter(client)
            .or_else(|| parent_app().filter(client))
    } else {
        own_app()
    };
    if let Some(AppBundle { id, name, path }) = candidate {
        return Resolved {
            id: AppId(id),
            name,
            ambiguous: false,
            app_path: Some(path),
        };
    }
    if !bundle.is_empty() && !shared_helper(bundle) {
        return Resolved {
            id: AppId(bundle.to_owned()),
            name: bundle.to_owned(),
            ambiguous: true,
            app_path: None,
        };
    }
    Resolved {
        id: AppId(format!("pid:{pid}")),
        name: format!("Process {pid} (temporary)"),
        ambiguous: true,
        app_path: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_resolves_once_per_pid_lifetime_and_prunes_exits() {
        let mut cache = Cache::default();
        let calls = std::cell::Cell::new(0);
        let get = |cache: &mut Cache, start, bundle| {
            cache.get_or_resolve(9, 10, start, bundle, || {
                calls.set(calls.get() + 1);
                resolve_with(10, bundle, || Some(app(bundle)), || None, || None)
            })
        };
        for _ in 0..50 {
            get(&mut cache, Some(StartTime(1, 2)), "old.app");
        }
        assert_eq!(calls.get(), 1);
        assert_eq!(
            get(&mut cache, Some(StartTime(2, 2)), "old.app").id.0,
            "old.app"
        );
        assert_eq!(calls.get(), 2);
        get(&mut cache, Some(StartTime(2, 2)), "changed.bundle");
        assert_eq!(calls.get(), 3);
        get(&mut cache, None, "changed.bundle");
        get(&mut cache, None, "changed.bundle");
        assert_eq!(calls.get(), 5);
        get(&mut cache, Some(StartTime(2, 2)), "changed.bundle");
        cache.retain(&[]);
        assert!(cache.entries.is_empty());
        get(&mut cache, Some(StartTime(2, 2)), "changed.bundle");
        assert_eq!(calls.get(), 7);
    }
    #[test]
    fn only_a_fresh_known_nonmember_may_skip_a_bundle_lookup() {
        let mut cache = Cache::default();
        let start = Some(StartTime(50, 1));
        let other = AppId("test.other".into());
        cache.get_or_resolve(101, 10, start, "test.app", || {
            resolve_with(10, "test.app", || Some(app("test.app")), || None, || None)
        });
        let now = cache.entries[&10].checked;
        assert!(cache.unrelated(101, 10, start, &other, now));
        assert_eq!(cache.skip_foreign(101, &other, now, |_| start), Some(10));
        assert_eq!(cache.skip_foreign(101, &other, now, |_| None), None);
        assert_eq!(
            cache.skip_foreign(101, &other, now, |_| Some(StartTime(51, 0))),
            None
        );
        assert_eq!(
            cache.skip_foreign(101, &AppId("test.app".into()), now, |_| start),
            None
        );
        assert_eq!(cache.skip_foreign(102, &other, now, |_| start), None);
        assert!(!cache.unrelated(101, 10, start, &AppId("test.app".into()), now));
        assert!(!cache.unrelated(102, 10, start, &other, now));
        assert!(!cache.unrelated(101, 10, None, &other, now));
        assert!(!cache.unrelated(101, 10, Some(StartTime(51, 0)), &other, now));
        assert!(!cache.unrelated(101, 10, start, &other, now + Duration::from_millis(200)));
        cache.entries.get_mut(&10).unwrap().resolved.ambiguous = true;
        assert!(!cache.unrelated(101, 10, start, &other, now));
        assert_eq!(cache.skip_foreign(101, &other, now, |_| start), None);
        cache.retain(&[]);
        assert!(cache.objects.is_empty());
    }
    #[test]
    fn finds_outer_bundle_not_nested_helper() {
        assert_eq!(
            outer_app(Path::new(
                "/Applications/Browser.app/Contents/Helpers/Helper.app/Contents/MacOS/Helper"
            )),
            Some(PathBuf::from("/Applications/Browser.app"))
        );
        assert_eq!(outer_app(Path::new("/usr/bin/tool")), None);
    }
    #[test]
    fn recognises_shared_webkit_services() {
        assert!(shared_helper("com.apple.WebKit.GPU"));
        assert!(!shared_helper("com.apple.Safari"));
    }

    fn app(id: &str) -> AppBundle {
        AppBundle {
            id: id.into(),
            name: id.into(),
            path: PathBuf::from(format!("/Applications/{id}.app")),
        }
    }

    #[test]
    fn webkit_responsibility_wins_then_parent_path_then_temporary_identity() {
        let resolved = resolve_with(
            10,
            "com.apple.WebKit.GPU",
            || panic!("shared executable isn't its owner"),
            || Some(app("com.apple.Safari")),
            || panic!("responsibility wins"),
        );
        assert_eq!(resolved.id.0, "com.apple.Safari");
        assert!(!resolved.ambiguous);
        assert!(resolved.app_path.is_some());
        // None also models a missing dlsym symbol: direct parent path is the fallback.
        let fallback = resolve_with(
            10,
            "com.apple.WebKit.GPU",
            || None,
            || None,
            || Some(app("parent.app")),
        );
        assert_eq!(fallback.id.0, "parent.app");
        let unknown = resolve_with(
            10,
            "com.apple.WebKit.GPU",
            || Some(app("com.apple.Safari")),
            || Some(app("com.apple.WebKit.GPU")),
            || None,
        );
        assert_eq!(unknown.id.0, "pid:10");
        assert!(unknown.ambiguous);
        assert!(unknown.name.contains("temporary"));
        assert!(unknown.app_path.is_none());
    }

    #[test]
    fn private_and_unattributed_webkit_never_enter_other_app_or_everything_membership() {
        use crate::policy::{self, Process};
        use audio_types::CaptureTarget;
        let attributed = resolve_with(
            10,
            "com.apple.WebKit.GPU",
            || None,
            || Some(app("private.app")),
            || Some(app("public.app")),
        );
        let unknown = resolve_with(11, "com.apple.WebKit.GPU", || None, || None, || None);
        let public = resolve_with(
            12,
            "public.app",
            || Some(app("public.app")),
            || None,
            || None,
        );
        let ps: Vec<_> = [attributed, unknown, public]
            .into_iter()
            .enumerate()
            .map(|(i, r)| Process {
                object: i as u32 + 10,
                pid: i as u32 + 10,
                id: r.id,
                name: r.name,
                app_path: r.app_path,
                ambiguous: r.ambiguous,
                playing: true,
                bundle: if i < 2 {
                    "com.apple.WebKit.GPU"
                } else {
                    "public.app"
                }
                .into(),
            })
            .collect();
        for target in [
            CaptureTarget::App(AppId("public.app".into())),
            CaptureTarget::EverythingExcept(vec![AppId("private.app".into())]),
        ] {
            assert_eq!(
                policy::select_processes(&ps, 1, 1, &target).unwrap().0,
                vec![12]
            );
        }
    }
}
